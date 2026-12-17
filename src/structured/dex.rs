//! DEX records are indexed once at pack time. Only complete records inside a
//! fragment are filtered. Decoding uses the local columns, never a global
//! string pool, method table or class dependency graph.
use super::{columns, dword, finish, join, read16, unzigzag, word, zigzag, Plan};
use crate::bytes::{invalid, var, Cursor, Result};
use std::ops::Range;

const STRING_ID: u8 = 1;
const TYPE_ID: u8 = 2;
const PROTO: u8 = 3;
const FIELD: u8 = 4;
const METHOD: u8 = 5;
const CLASS: u8 = 6;
pub(super) const STRING: u8 = 7;
const TYPES: u8 = 8;
const ANNOTATIONS: u8 = 9;
const DIRECTORY: u8 = 10;
const MEMBERS: u8 = 11;
const CODE: u8 = 12;
pub(super) const IMPLICIT_IDS: u8 = 13;
pub(super) const LINKED: u8 = 14;
pub(super) const SPLIT_LINKED: u8 = 15;
mod linked;
mod operands;
pub(super) const SCRATCH: usize = linked::SCRATCH;

pub(crate) struct Layout(Vec<Section>);

struct Section {
    tag: u8,
    range: Range<usize>,
    // Variable-size records use a list of absolute boundaries including end.
    ends: Vec<usize>,
}

fn stride(tag: u8) -> usize {
    match tag {
        STRING_ID | TYPE_ID => 4,
        PROTO => 12,
        FIELD | METHOD => 8,
        CLASS => 32,
        _ => 0,
    }
}

fn skip(c: &mut Cursor<'_>, count: u32, width: usize) -> Result<()> {
    if count as usize > c.0.len() / width {
        return Err(invalid("truncated DEX record"));
    }
    c.take(count as usize * width)?;
    Ok(())
}

fn sleb(c: &mut Cursor<'_>) -> Result<i32> {
    let mut v = 0u32;
    for shift in (0..35).step_by(7) {
        let b = c.byte()?;
        v |= u32::from(b & 127) << shift;
        if b < 128 {
            if shift < 28 && b & 64 != 0 {
                v |= u32::MAX << (shift + 7);
            }
            return Ok(v as i32);
        }
    }
    Err(invalid("bad DEX signed varint"))
}

fn string_data<'a>(c: &mut Cursor<'a>) -> Result<&'a [u8]> {
    let n =
        c.0.iter()
            .position(|&b| b == 0)
            .ok_or_else(|| invalid("unterminated DEX string"))?;
    Ok(&c.take(n + 1)?[..n])
}

// Some packagers reserve extra bytes for DEX offsets. Such a value must
// keep its original ULEB128 width. Leave the section verbatim in that case.
fn read_canonical(c: &mut Cursor<'_>, canonical: &mut bool) -> Result<u32> {
    let before = c.0.len();
    let value = c.var()?;
    let width = (32 - value.leading_zeros()).max(1).div_ceil(7) as usize;
    *canonical &= before - c.0.len() == width;
    Ok(value)
}

fn skip_record(c: &mut Cursor<'_>, tag: u8, canonical: &mut bool) -> Result<()> {
    match tag {
        STRING => {
            read_canonical(c, canonical)?;
            string_data(c)?;
        }
        TYPES | ANNOTATIONS => {
            let n = c.u32()?;
            skip(c, n, if tag == TYPES { 2 } else { 4 })?;
        }
        DIRECTORY => {
            c.take(4)?;
            let counts = [c.u32()?, c.u32()?, c.u32()?];
            for n in counts {
                skip(c, n, 8)?;
            }
        }
        MEMBERS => {
            let counts = [
                read_canonical(c, canonical)?,
                read_canonical(c, canonical)?,
                read_canonical(c, canonical)?,
                read_canonical(c, canonical)?,
            ];
            for (k, n) in counts.into_iter().enumerate() {
                for _ in 0..n {
                    read_canonical(c, canonical)?;
                    read_canonical(c, canonical)?;
                    if k >= 2 {
                        read_canonical(c, canonical)?;
                    }
                }
            }
        }
        CODE => {
            c.take(6)?;
            let tries = read16(c)?;
            c.take(4)?;
            let units = c.u32()?;
            skip(c, units, 2)?;
            if tries != 0 {
                if units & 1 != 0 {
                    c.take(2)?;
                }
                c.take(tries as usize * 8)?;
                for _ in 0..c.var()? {
                    let count = sleb(c)?;
                    for _ in 0..count.unsigned_abs() {
                        c.var()?;
                        c.var()?;
                    }
                    if count <= 0 {
                        c.var()?;
                    }
                }
            }
        }
        _ => return Err(invalid("unknown DEX record")),
    }
    Ok(())
}

impl Layout {
    pub(super) fn parse(data: &[u8]) -> Result<Self> {
        if !data.starts_with(b"dex\n")
            || data.len() < 112
            || data[7] != 0
            || !data[4..7].iter().all(u8::is_ascii_digit)
            || dword(data, 32)? as usize != data.len()
            || dword(data, 36)? != 112
            || dword(data, 40)? != 0x12345678
        {
            return Err(invalid("unsupported DEX header"));
        }
        let at = dword(data, 52)? as usize;
        let mut map = Cursor(data.get(at..).ok_or_else(|| invalid("missing DEX map"))?);
        let count = map.u32()? as usize;
        if count > map.0.len() / 12 || count > 65536 {
            return Err(invalid("invalid DEX map length"));
        }
        let mut sections = Vec::new();
        for i in 0..count {
            let row = map.take(12)?;
            let tag = match word(row, 0)? {
                k @ 1..=6 => k as u8,
                0x1001 => TYPES,
                0x1002 | 0x1003 => ANNOTATIONS,
                0x2000 => MEMBERS,
                0x2001 => CODE,
                0x2002 => STRING,
                0x2006 => DIRECTORY,
                _ => continue,
            };
            let n = dword(row, 4)? as usize;
            let start = dword(row, 8)? as usize;
            let end = if i + 1 < count {
                dword(map.0, 8)? as usize
            } else {
                data.len()
            };
            if start < 112 || end > data.len() || end <= start || n == 0 || n > end - start {
                return Err(invalid("bad DEX section range"));
            }
            let width = stride(tag);
            let mut ends = Vec::new();
            let limit = if let Some(max) = (end - start).checked_div(width) {
                if n > max {
                    return Err(invalid("bad DEX table length"));
                }
                start + n * width
            } else {
                let mut c = Cursor(&data[start..end]);
                ends.push(start);
                let mut canonical = true;
                for j in 0..n {
                    skip_record(&mut c, tag, &mut canonical)?;
                    if (tag == CODE || tag == TYPES) && j + 1 < n {
                        c.take((end - c.0.len()).wrapping_neg() & 3)?;
                    }
                    ends.push(end - c.0.len());
                }
                if !canonical {
                    continue;
                }
                end - c.0.len()
            };
            sections.push(Section {
                tag,
                range: start..limit,
                ends,
            });
        }
        if sections
            .windows(2)
            .any(|s| s[0].range.end > s[1].range.start)
        {
            return Err(invalid("overlapping DEX tables"));
        }
        Ok(Self(sections))
    }

    pub(super) fn encode(&self, plan: &mut Plan<'_>, split: bool) -> Result<()> {
        let first = plan.pos == 0;
        for (i, section) in self.0.iter().enumerate() {
            let a = section.range.start.max(plan.pos);
            let b = section.range.end.min(plan.end);
            if a >= b {
                continue;
            }
            let tag = section.tag;
            let width = stride(tag);
            let (range, records) = if width > 0 {
                let base = section.range.start;
                let first = base + (a - base).div_ceil(width) * width;
                let end = base + (b - base) / width * width;
                (first..end, &[][..])
            } else {
                let lo = section.ends.partition_point(|&x| x < a);
                let hi = section.ends.partition_point(|&x| x <= b);
                if hi <= lo + 1 {
                    continue;
                }
                let bounds = &section.ends[lo..hi];
                (bounds[0]..bounds[bounds.len() - 1], bounds)
            };
            if range.is_empty() {
                continue;
            }
            let d = &plan.data[range.clone()];
            if first && range == section.range {
                if tag == STRING_ID
                    && self.0.iter().find(|s| s.tag == STRING).is_some_and(|s| {
                        s.range.start >= range.end
                            && s.range.end <= plan.end
                            && s.ends.len() == d.len() / 4 + 1
                            && d.as_chunks::<4>()
                                .0
                                .iter()
                                .zip(&s.ends)
                                .all(|(x, &off)| u32::from_le_bytes(*x) as usize == off)
                    })
                {
                    plan.push(range, IMPLICIT_IDS, &[])?;
                    continue;
                }
                if tag == CODE {
                    if let Some(members) = self
                        .0
                        .get(i + 1)
                        .filter(|s| s.tag == MEMBERS && s.range.end <= plan.end)
                    {
                        if let Ok(body) = linked::encode(plan.data, section, members, split) {
                            let kind = if split { SPLIT_LINKED } else { LINKED };
                            plan.push(range.start..members.range.end, kind, &body)?;
                            continue;
                        }
                    }
                }
            }
            let body = match tag {
                FIELD | METHOD => encode_refs(d)?,
                STRING => encode_strings(d)?,
                TYPES | ANNOTATIONS | DIRECTORY | MEMBERS => encode_lists(tag, plan.data, records)?,
                CODE => encode_code(plan.data, records, None, false)?,
                _ => encode_table(tag, d)?,
            };
            plan.push(range, tag, &body)?;
        }
        Ok(())
    }
}

// Delta with a separate zero sentinel, used for optional offsets. The
// reference remains the last non-null offset on both sides.
fn delta(out: &mut Vec<u8>, last: &mut u32, v: u32) {
    if v == 0 {
        out.push(0);
    } else {
        // The delta that would yield zero is unused. Move its code
        // to zero's slot to make space for the sentinel without overflow.
        let diff = zigzag(v.wrapping_sub(*last));
        let hole = zigzag(last.wrapping_neg());
        var(out, if diff < hole { diff + 1 } else { diff });
        *last = v;
    }
}
fn undelta(c: &mut Cursor<'_>, last: &mut u32) -> Result<u32> {
    let x = c.var()?;
    if x == 0 {
        Ok(0)
    } else {
        let hole = zigzag(last.wrapping_neg());
        *last = last.wrapping_add(unzigzag(if x <= hole { x - 1 } else { x }));
        Ok(*last)
    }
}

fn compact(out: &mut Vec<u8>, v: u32) {
    out.extend((v.min(65535) as u16).to_le_bytes());
    if v >= 65535 {
        var(out, v - 65535);
    }
}
fn read_compact(c: &mut Cursor<'_>) -> Result<u32> {
    let v = read16(c)?;
    if v < 65535 {
        Ok(u32::from(v))
    } else {
        c.var()?
            .checked_add(65535)
            .ok_or_else(|| invalid("DEX index overflow"))
    }
}

fn encode_table(tag: u8, data: &[u8]) -> Result<Vec<u8>> {
    let mut cols: [Vec<u8>; 8] = Default::default();
    let mut last = [0u32; 8];
    for row in data.chunks_exact(stride(tag)) {
        for (i, w) in row.as_chunks::<4>().0.iter().enumerate() {
            let v = u32::from_le_bytes(*w);
            match (tag, i) {
                (PROTO, 0) | (CLASS, 2 | 4) => compact(&mut cols[i], v),
                (CLASS, 1) => var(&mut cols[i], v),
                (STRING_ID | TYPE_ID, _) | (PROTO, 1) | (CLASS, 0) => {
                    var(&mut cols[i], v.wrapping_sub(last[i]));
                    last[i] = v;
                }
                _ => delta(&mut cols[i], &mut last[i], v),
            }
        }
    }
    Ok(join(&cols))
}

fn restore_table(tag: u8, src: &[u8], dst: &mut [u8]) -> Result<()> {
    let mut cols = columns::<8>(src)?;
    let mut last = [0u32; 8];
    let width = stride(tag);
    if width == 0 || !dst.len().is_multiple_of(width) {
        return Err(invalid("DEX table size mismatch"));
    }
    for row in dst.chunks_exact_mut(width) {
        for (i, w) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = match (tag, i) {
                (PROTO, 0) | (CLASS, 2 | 4) => read_compact(&mut cols[i])?,
                (CLASS, 1) => cols[i].var()?,
                (STRING_ID | TYPE_ID, _) | (PROTO, 1) | (CLASS, 0) => {
                    last[i] = last[i].wrapping_add(cols[i].var()?);
                    last[i]
                }
                _ => undelta(&mut cols[i], &mut last[i])?,
            };
            w.copy_from_slice(&v.to_le_bytes());
        }
    }
    finish(&cols)
}

fn encode_refs(src: &[u8]) -> Result<Vec<u8>> {
    let [mut owners, mut counts, mut ty, mut names] = std::array::from_fn(|_| Vec::new());
    let mut prev = 0u16;
    let mut count = 0;
    for row in src.as_chunks::<8>().0 {
        let owner = word(row, 0)?;
        if count == 0 || owner != prev {
            if count != 0 {
                var(&mut counts, count);
            }
            var(&mut owners, u32::from(owner.wrapping_sub(prev)));
            count = 0;
            prev = owner;
        }
        count += 1;
        ty.extend_from_slice(&row[2..4]);
        compact(&mut names, dword(row, 4)?);
    }
    var(&mut counts, count);
    Ok(join(&[owners, counts, ty, names]))
}

fn restore_refs(src: &[u8], dst: &mut [u8]) -> Result<()> {
    let [mut owners, mut counts, mut ty, mut names] = columns(src)?;
    if !dst.len().is_multiple_of(8) {
        return Err(invalid("bad DEX member table"));
    }
    let mut left = 0;
    let mut owner = 0u16;
    for row in dst.as_chunks_mut::<8>().0 {
        if left == 0 {
            owner = owner.wrapping_add(narrow(owners.var()?)?);
            left = counts.var()?;
            if left == 0 {
                return Err(invalid("empty owner run"));
            }
        }
        left -= 1;
        row[..2].copy_from_slice(&owner.to_le_bytes());
        row[2..4].copy_from_slice(ty.take(2)?);
        row[4..].copy_from_slice(&read_compact(&mut names)?.to_le_bytes());
    }
    if left != 0 {
        return Err(invalid("long owner run"));
    }
    finish(&[owners, counts, ty, names])
}

fn encode_strings(data: &[u8]) -> Result<Vec<u8>> {
    let mut c = Cursor(data);
    let [mut prefix, mut suffix, mut extra] = std::array::from_fn(|_| Vec::new());
    let mut prev: &[u8] = &[];
    while !c.0.is_empty() {
        let chars = c.var()?;
        let s = string_data(&mut c)?;
        let k = prev
            .iter()
            .zip(s)
            .take(255)
            .take_while(|(a, b)| a == b)
            .count();
        prefix.push(k as u8);
        suffix.extend_from_slice(&s[k..]);
        suffix.push(0);
        var(
            &mut extra,
            (s.len() as u32)
                .checked_sub(chars)
                .ok_or_else(|| invalid("bad MUTF-8 length"))?,
        );
        prev = s;
    }
    Ok(join(&[prefix, suffix, extra]))
}

struct Sink<'a> {
    data: &'a mut [u8],
    pos: usize,
}

impl Sink<'_> {
    #[inline(always)]
    fn copy(&mut self, src: &[u8]) -> Result<()> {
        let tail = &mut self.data[self.pos..];
        if src.len() > tail.len() {
            return Err(invalid("DEX output overflow"));
        }
        tail[..src.len()].copy_from_slice(src);
        self.pos += src.len();
        Ok(())
    }
    fn integer(&mut self, x: u32) -> Result<()> {
        self.copy(&x.to_le_bytes())
    }
    fn leb(&mut self, mut v: u32) -> Result<()> {
        while v >= 128 {
            self.copy(&[v as u8 | 128])?;
            v >>= 7;
        }
        self.copy(&[v as u8])
    }
    fn finish(self) -> Result<()> {
        if self.pos == self.data.len() {
            Ok(())
        } else {
            Err(invalid("incomplete DEX section"))
        }
    }
}

pub(super) fn restore_strings(
    src: &[u8],
    dst: &mut [u8],
    ids: Option<&mut [u8]>,
    base: usize,
) -> Result<()> {
    let mut ids = ids.map(|data| Sink { data, pos: 0 });
    let [mut prefix, mut suffix, mut extra] = columns(src)?;
    let mut sink = Sink { data: dst, pos: 0 };
    let (mut prev, mut size) = (0, 0);
    while !prefix.0.is_empty() {
        if let Some(out) = ids.as_mut() {
            out.integer((base + sink.pos) as u32)?;
        }
        let k = prefix.byte()? as usize;
        let s = string_data(&mut suffix)?;
        let chars = ((k + s.len()) as u32)
            .checked_sub(extra.var()?)
            .ok_or_else(|| invalid("bad DEX string length"))?;
        sink.leb(chars)?;
        if k > size || k > sink.data.len() - sink.pos {
            return Err(invalid("bad DEX string prefix"));
        }
        sink.data.copy_within(prev..prev + k, sink.pos);
        prev = sink.pos;
        size = k + s.len();
        sink.pos += k;
        sink.copy(s)?;
        sink.copy(&[0])?;
    }
    sink.finish()?;
    if let Some(ids) = ids {
        ids.finish()?;
    }
    finish(&[prefix, suffix, extra])
}

fn narrow(v: u32) -> Result<u16> {
    v.try_into().map_err(|_| invalid("DEX word overflow"))
}

// Type lists, annotations and class_data have the same shape: a short
// vector of counts followed by a variable number of typed references.
fn encode_lists(tag: u8, data: &[u8], bounds: &[usize]) -> Result<Vec<u8>> {
    let mut cols: [Vec<u8>; 14] = std::array::from_fn(|_| Vec::new());
    let mut last = [0u32; 4];
    for pair in bounds.windows(2) {
        let mut c = Cursor(&data[pair[0]..pair[1]]);
        match tag {
            TYPES => {
                let n = c.u32()?;
                var(&mut cols[0], n);
                cols[1].extend_from_slice(c.take(n as usize * 2)?);
                var(&mut cols[2], c.0.len() as u32);
                cols[3].extend_from_slice(c.0);
            }
            ANNOTATIONS => {
                let n = c.u32()?;
                var(&mut cols[0], n);
                for _ in 0..n {
                    delta(&mut cols[1], &mut last[0], c.u32()?);
                }
            }
            DIRECTORY => {
                delta(&mut cols[3], &mut last[3], c.u32()?);
                let sizes = [c.u32()?, c.u32()?, c.u32()?];
                for (k, n) in sizes.into_iter().enumerate() {
                    var(&mut cols[k], n);
                    let mut prev = 0u32;
                    for _ in 0..n {
                        let v = c.u32()?;
                        var(&mut cols[4 + k], v.wrapping_sub(prev));
                        prev = v;
                        delta(&mut cols[7 + k], &mut last[k], c.u32()?);
                    }
                }
            }
            MEMBERS => {
                let sizes = [c.var()?, c.var()?, c.var()?, c.var()?];
                for (k, n) in sizes.into_iter().enumerate() {
                    var(&mut cols[k], n);
                    for _ in 0..n {
                        var(&mut cols[4 + k], c.var()?);
                        var(&mut cols[8 + k], c.var()?);
                        if k >= 2 {
                            delta(&mut cols[10 + k], &mut last[k], c.var()?);
                        }
                    }
                }
            }
            _ => unreachable!(),
        }
    }
    Ok(join(&cols))
}

fn restore_lists(tag: u8, src: &[u8], dst: &mut [u8]) -> Result<()> {
    let mut cols = columns::<14>(src)?;
    let mut last = [0u32; 4];
    let mut out = Sink { data: dst, pos: 0 };
    while !cols[0].0.is_empty() {
        match tag {
            TYPES => {
                let n = cols[0].var()?;
                out.integer(n)?;
                if n as usize > cols[1].0.len() / 2 {
                    return Err(invalid("truncated DEX type list"));
                }
                out.copy(cols[1].take(n as usize * 2)?)?;
                let pad = cols[2].var()? as usize;
                out.copy(cols[3].take(pad)?)?;
            }
            ANNOTATIONS => {
                let n = cols[0].var()?;
                out.integer(n)?;
                for _ in 0..n {
                    out.integer(undelta(&mut cols[1], &mut last[0])?)?;
                }
            }
            DIRECTORY => {
                out.integer(undelta(&mut cols[3], &mut last[3])?)?;
                let sizes = [cols[0].var()?, cols[1].var()?, cols[2].var()?];
                for n in sizes {
                    out.integer(n)?;
                }
                for (k, n) in sizes.into_iter().enumerate() {
                    let mut prev = 0u32;
                    for _ in 0..n {
                        prev = prev.wrapping_add(cols[4 + k].var()?);
                        out.integer(prev)?;
                        out.integer(undelta(&mut cols[7 + k], &mut last[k])?)?;
                    }
                }
            }
            MEMBERS => {
                let sizes = [
                    cols[0].var()?,
                    cols[1].var()?,
                    cols[2].var()?,
                    cols[3].var()?,
                ];
                for n in sizes {
                    out.leb(n)?;
                }
                for (k, n) in sizes.into_iter().enumerate() {
                    for _ in 0..n {
                        out.leb(cols[4 + k].var()?)?;
                        out.leb(cols[8 + k].var()?)?;
                        if k >= 2 {
                            out.leb(undelta(&mut cols[10 + k], &mut last[k])?)?;
                        }
                    }
                }
            }
            _ => unreachable!(),
        }
    }
    out.finish()?;
    finish(&cols)
}

// Decode the opcode only once when building these tables. The unit count
// is zero for variable-width payloads and for unknown opcodes.
const fn fixed_width(op: u8) -> u8 {
    match op {
        0 => 0,
        0x18 => 5,
        0xfa | 0xfb => 4,
        0x03
        | 0x06
        | 0x09
        | 0x14
        | 0x17
        | 0x1b
        | 0x24..=0x26
        | 0x2a..=0x2c
        | 0x6e..=0x72
        | 0x74..=0x78
        | 0xfc
        | 0xfd => 3,
        0x02
        | 0x05
        | 0x08
        | 0x13
        | 0x15
        | 0x16
        | 0x19
        | 0x1a
        | 0x1c
        | 0x1f
        | 0x20
        | 0x22
        | 0x23
        | 0x29
        | 0x2d..=0x3d
        | 0x44..=0x6d
        | 0x90..=0xaf
        | 0xd0..=0xe2
        | 0xfe
        | 0xff => 2,
        0x3e..=0x43 | 0x73 | 0x79..=0x7a | 0xe3..=0xf9 => 0,
        _ => 1,
    }
}

struct Opcode {
    units: u8,
    reference: u8,
    column: u8,
}

static OPCODES: [Opcode; 256] = {
    let mut table = [const {
        Opcode {
            units: 0,
            reference: 0,
            column: 0,
        }
    }; 256];
    let mut i = 0;
    while i < table.len() {
        let op = i as u8;
        table[i] = Opcode {
            units: fixed_width(op),
            reference: operand(op) as u8,
            column: operands::lane(op) as u8,
        };
        i += 1;
    }
    table
};

// Switch and array payloads contain data. Unknown opcodes keep the
// remainder of the current method opaque.
#[cold]
fn variable_width(head: u16, next: &[u8], left: usize) -> Result<usize> {
    Ok(match head as u8 {
        0 if head != 0 => {
            let count = word(next, 0)? as usize;
            match head {
                0x100 => 4 + 2 * count,
                0x200 => 2 + 4 * count,
                0x300 => {
                    let bytes = count as u64 * u64::from(dword(next, 2)?);
                    usize::try_from(4 + bytes.div_ceil(2))
                        .map_err(|_| invalid("bad DEX array payload"))?
                }
                _ => left,
            }
        }
        0 => 1,
        _ => left,
    })
}

#[inline(always)]
fn width(head: u16, next: &[u8], left: usize) -> Result<usize> {
    let fixed = OPCODES[head as u8 as usize].units;
    let units = if fixed == 0 {
        variable_width(head, next, left)?
    } else {
        usize::from(fixed)
    };
    if units > left {
        return Err(invalid("DEX instruction overrun"));
    }
    Ok(units)
}

const OPS: usize = 10;
const STR: usize = 11;
const TYPE: usize = 12;
const FREF: usize = 13;
const MREF: usize = 14;
const N: usize = 19;

const fn operand(op: u8) -> usize {
    match op {
        0x1a => STR,
        0x1c | 0x1f | 0x20 | 0x22..=0x25 => TYPE,
        0x52..=0x6d => FREF,
        0x6e..=0x72 | 0x74..=0x78 => MREF,
        _ => OPS,
    }
}

fn encode_code(
    data: &[u8],
    bounds: &[usize],
    ctx: Option<&linked::Context<'_>>,
    split: bool,
) -> Result<Vec<u8>> {
    let mut cols: [Vec<u8>; N] = std::array::from_fn(|_| Vec::new());
    let mut operands = operands::Encoder::default();
    let mut debug = 0;
    for (index, pair) in bounds.windows(2).enumerate() {
        let mut c = Cursor(&data[pair[0]..pair[1]]);
        let regs = read16(&mut c)?;
        let ins = read16(&mut c)?;
        let outs = read16(&mut c)?;
        let tries = read16(&mut c)?;
        var(&mut cols[0], u32::from(regs.wrapping_sub(ins)));
        var(&mut cols[1], u32::from(ins));
        var(&mut cols[2], u32::from(outs));
        var(&mut cols[3], u32::from(tries));
        delta(&mut cols[4], &mut debug, c.u32()?);
        let units = c.u32()?;
        var(&mut cols[5], units);
        let mut state = ctx.map(|m| m.state(index, regs, ins)).transpose()?;
        let mut code = Cursor(c.take(units as usize * 2)?);
        while !code.0.is_empty() {
            let left = code.0.len() / 2;
            let h = read16(&mut code)?;
            let len = width(h, code.0, left)?;
            if split && operands.write(&mut cols[OPS], h, len, &mut code)? {
                continue;
            }
            cols[OPS].extend(h.to_le_bytes());
            let lane = operand(h as u8);
            let first = if len > 1 { word(code.0, 0)? } else { 0 };
            let rest = if lane == OPS {
                len - 1
            } else {
                let v = read16(&mut code)?;
                let mut absolute = true;
                if let (Some(m), Some(st)) = (ctx, &state) {
                    if let Some(ty) = st.receiver(h, code.0)? {
                        let relative = ty != u16::MAX && m.owner(lane, v) == Some(ty);
                        cols[lane + 2].push(u8::from(relative));
                        if relative {
                            var(
                                &mut cols[lane + 4],
                                u32::from(v.wrapping_sub(m.base(lane, ty))),
                            );
                            absolute = false;
                        }
                    }
                }
                if absolute {
                    cols[lane].extend(v.to_le_bytes());
                }
                len - 2
            };
            if let (Some(m), Some(st)) = (ctx, &mut state) {
                st.update(m, h, first);
            }
            cols[OPS].extend_from_slice(code.take(rest * 2)?);
        }
        if tries != 0 {
            let k = tries as usize * 8 + (units as usize & 1) * 2;
            cols[6].extend_from_slice(c.take(k)?);
        }
        var(&mut cols[7], c.0.len() as u32);
        cols[if tries == 0 { 8 } else { 9 }].extend_from_slice(c.0);
    }
    if split {
        cols[OPS] = operands.finish(std::mem::take(&mut cols[OPS]));
    }
    Ok(join(&cols))
}

fn restore_code(
    src: &[u8],
    dst: &mut [u8],
    ctx: Option<&linked::Context<'_>>,
    split: bool,
) -> Result<()> {
    let mut cols = columns::<N>(src)?;
    let mut operands = split
        .then(|| operands::Decoder::open(&mut cols[OPS]))
        .transpose()?;
    let mut out = Sink { data: dst, pos: 0 };
    let mut debug = 0;
    let mut index = 0;
    while !cols[0].0.is_empty() {
        let locals = narrow(cols[0].var()?)?;
        let ins = narrow(cols[1].var()?)?;
        let tries = narrow(cols[3].var()?)?;
        for v in [
            locals.wrapping_add(ins),
            ins,
            narrow(cols[2].var()?)?,
            tries,
        ] {
            out.copy(&v.to_le_bytes())?;
        }
        out.integer(undelta(&mut cols[4], &mut debug)?)?;
        let units = cols[5].var()?;
        out.integer(units)?;
        let mut state = ctx
            .map(|m| m.state(index, locals.wrapping_add(ins), ins))
            .transpose()?;
        index += 1;
        let mut left = units as usize;
        if left > (out.data.len() - out.pos) / 2 {
            return Err(invalid("oversized DEX code item"));
        }
        while left != 0 {
            if let Some(reader) = operands.as_mut() {
                let used = reader.read(&mut cols[OPS], left, &mut out)?;
                if used != 0 {
                    left -= used;
                    continue;
                }
            }
            let h = read16(&mut cols[OPS])?;
            let len = width(h, cols[OPS].0, left)?;
            out.copy(&h.to_le_bytes())?;
            let lane = usize::from(OPCODES[h as u8 as usize].reference);
            let (rest, first) = if lane == OPS {
                (len - 1, if len > 1 { word(cols[OPS].0, 0)? } else { 0 })
            } else {
                let mut relative = None;
                if let (Some(m), Some(st)) = (ctx, &state) {
                    if let Some(ty) = st.receiver(h, cols[OPS].0)? {
                        match cols[lane + 2].byte()? {
                            0 => (),
                            1 if ty != u16::MAX => {
                                let delta = narrow(cols[lane + 4].var()?)?;
                                relative = Some(m.base(lane, ty).wrapping_add(delta));
                            }
                            _ => return Err(invalid("bad member reference mode")),
                        }
                    }
                }
                let v = match relative {
                    Some(v) => v,
                    None => read16(&mut cols[lane])?,
                };
                out.copy(&v.to_le_bytes())?;
                (len - 2, v)
            };
            if let (Some(m), Some(st)) = (ctx, &mut state) {
                st.update(m, h, first);
            }
            if rest != 0 {
                out.copy(cols[OPS].take(rest * 2)?)?;
            }
            left -= len;
        }
        if tries != 0 {
            let k = tries as usize * 8 + (units as usize & 1) * 2;
            out.copy(cols[6].take(k)?)?;
        }
        let n = cols[7].var()? as usize;
        out.copy(cols[if tries == 0 { 8 } else { 9 }].take(n)?)?;
    }
    if let Some(reader) = operands {
        reader.finish()?;
    }
    out.finish()?;
    finish(&cols)
}

pub(super) fn restore(tag: u8, src: &[u8], front: &[u8], dst: &mut [u8]) -> Result<()> {
    match tag {
        STRING_ID | TYPE_ID | PROTO | CLASS => restore_table(tag, src, dst),
        FIELD | METHOD => restore_refs(src, dst),
        TYPES | ANNOTATIONS | DIRECTORY | MEMBERS => restore_lists(tag, src, dst),
        CODE => restore_code(src, dst, None, false),
        LINKED | SPLIT_LINKED => linked::restore(front, src, dst, tag == SPLIT_LINKED),
        _ => Err(invalid("invalid DEX filter")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_offset_delta_has_no_sentinel_collision() {
        let input = [
            0,
            0x8000_0000,
            1,
            0,
            0x8000_0001,
            u32::MAX,
            u32::MAX,
            0,
            0x7fff_ffff,
            0x8000_0000,
        ];
        let mut bytes = Vec::new();
        let mut prev = 0;
        for v in input {
            delta(&mut bytes, &mut prev, v);
        }
        let mut stream = Cursor(&bytes);
        prev = 0;
        for v in input {
            assert_eq!(undelta(&mut stream, &mut prev).unwrap(), v);
        }
        assert!(stream.0.is_empty());
    }

    #[test]
    fn linked_members_derive_offsets_and_relative_operands() {
        fn set(d: &mut [u8], i: usize, v: usize) {
            d[i..i + 4].copy_from_slice(&(v as u32).to_le_bytes());
        }
        // One prototype, three fields and methods, and a single class.
        let mut bytes = vec![0; 204];
        for (offset, count, start) in [(72, 1, 112), (80, 3, 124), (88, 3, 148), (96, 1, 172)] {
            set(&mut bytes, offset, count);
            set(&mut bytes, offset + 4, start);
        }
        for base in [124, 148] {
            bytes[base + 8] = 1;
            bytes[base + 16] = 1;
        }
        bytes[124 + 16 + 2] = 1;
        bytes[172] = 1;
        let start = bytes.len();
        // One instance receiver v1. iget-object v0,v1,field@2 then
        // invoke-virtual {v0},method@2. Both references are relative.
        for h in [
            2u16, 1, 1, 0, 0, 0, 8, 0, 0x1054, 2, 0x106e, 2, 0, 0x001a, 19, 0xe,
        ] {
            bytes.extend(h.to_le_bytes());
        }
        let split = bytes.len();
        set(&mut bytes, 172 + 24, split);
        bytes.extend([0, 1, 1, 0, 1, 2, 1, 1]);
        var(&mut bytes, start as u32);
        let end = bytes.len();
        let code = Section {
            range: start..split,
            tag: CODE,
            ends: vec![start, split],
        };
        let members = Section {
            range: split..end,
            tag: MEMBERS,
            ends: vec![split, end],
        };
        for split in [false, true] {
            let body = linked::encode(&bytes, &code, &members, split).unwrap();
            let mut reader = Cursor(&body);
            assert_eq!(reader.var().unwrap(), 1);
            assert_eq!(reader.var().unwrap(), 32);
            let [_, _, ops] = crate::structured::lanes(&mut reader).unwrap();
            let cols = columns::<N>(ops.0).unwrap();
            for lane in [FREF, MREF] {
                assert!(cols[lane].0.is_empty());
                assert_eq!(cols[lane + 2].0, [1]);
                assert_eq!(cols[lane + 4].0, [1]);
            }
            let mut dst = vec![0; end - start];
            linked::restore(&bytes[..start], &body, &mut dst, split).unwrap();
            assert_eq!(dst, bytes[start..]);
            for n in 0..body.len() {
                assert!(linked::restore(&bytes[..start], &body[..n], &mut dst, split).is_err());
            }
            for i in 0..body.len() {
                let mut mutated = body.clone();
                mutated[i] ^= 0xff;
                let _ = linked::restore(&bytes[..start], &mutated, &mut dst, split);
            }
        }
    }

    #[test]
    fn switch_array_payloads_and_exception_bytes_remain_opaque() {
        let units = [
            0x0100u16, 1, 0, 0, 0x006e, 0, 0x0200, 1, 0, 0, 0x006e, 0, 0x0300, 1, 3, 0, 0x0052,
            0xff01, 0x000e,
        ];
        let mut record = vec![0; 16];
        record[6] = 1;
        record[12] = units.len() as u8;
        for word in units {
            record.extend(word.to_le_bytes());
        }
        // Nonzero alignment, try item and a catch-all handler.
        record.extend([0x7a, 0x62, 0, 0, 0, 0, 1, 0, 1, 0, 1, 0, 4]);
        let mut cursor = Cursor(&record);
        skip_record(&mut cursor, CODE, &mut true).unwrap();
        assert!(cursor.0.is_empty());
        for split in [false, true] {
            let plan = encode_code(&record, &[0, record.len()], None, split).unwrap();
            let mut dst = vec![0; record.len()];
            restore_code(&plan, &mut dst, None, split).unwrap();
            assert_eq!(dst, record);
        }
    }
}

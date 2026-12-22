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
pub(super) const DIRECTORY_MEMBERS: u8 = 16;
pub(super) const DIRECTORY_CODE: u8 = 17;
pub(super) const OFFSET_RUNS: u8 = 18;
pub(super) mod directory;
mod operands;
mod references;
mod tables;
use tables::{encode_refs, encode_table, restore_refs, restore_table};
pub(super) const SCRATCH: usize = directory::SCRATCH;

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

const HIGH_BITS: u64 = 0x8080_8080_8080_8080;

#[inline]
fn continuations(word: u64) -> u64 {
    word & !(word << 1) & HIGH_BITS
}

// Locate the NUL and count UTF-16 units in the same pass. An encoded
// MUTF-8 NUL uses two nonzero bytes. On a borrow, a 0x01 just after a
// zero can also be marked. Only the least significant mark is used.
fn string_data<'a>(c: &mut Cursor<'a>) -> Result<(&'a [u8], usize)> {
    let mut tail = c.0;
    let mut extra = 0;
    while let Some(&bytes) = tail.first_chunk::<8>() {
        let word = u64::from_le_bytes(bytes);
        let zero = word.wrapping_sub(0x0101_0101_0101_0101) & !word & HIGH_BITS;
        let marks = continuations(word);
        if zero != 0 {
            let n = c.0.len() - tail.len() + (zero.trailing_zeros() / 8) as usize;
            let before_zero = (zero - 1) & !zero;
            extra += (marks & before_zero).count_ones() as usize;
            return Ok((&c.take(n + 1)?[..n], n - extra));
        }
        extra += marks.count_ones() as usize;
        tail = &tail[8..];
    }
    for (i, &v) in tail.iter().enumerate() {
        if v == 0 {
            let n = c.0.len() - tail.len() + i;
            return Ok((&c.take(n + 1)?[..n], n - extra));
        }
        extra += usize::from(v & 0xc0 == 0x80);
    }
    Err(invalid("unterminated DEX string"))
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
            let units = read_canonical(c, canonical)?;
            let (_, actual) = string_data(c)?;
            // Even malformed inputs must round-trip. If this length cannot
            // be derived exactly, leave the whole string section untouched.
            *canonical &= units as usize == actual;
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
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..count {
            let row = map.take(12)?;
            let kind = word(row, 0)?;
            if !seen.insert(kind) {
                return Err(invalid("duplicate DEX map entry"));
            }
            let tag = match kind {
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

    pub(super) fn encode(&self, plan: &mut Plan<'_>) -> Result<()> {
        let first = plan.pos == 0;
        // Both spans belong to this record. They can occur in either order
        // and need not be adjacent. The spans between them remain independent.
        let mut directory = None;
        if first {
            let whole = |tag| {
                self.0
                    .iter()
                    .find(|s| s.tag == tag && s.range.end <= plan.end)
            };
            if let (Some(code), Some(members)) = (whole(CODE), whole(MEMBERS)) {
                match directory::encode(plan.data, code, members) {
                    Ok(pair) => directory = Some(pair),
                    Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {}
                    Err(e) => return Err(e),
                }
            }
        }
        for section in &self.0 {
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
                if tag == STRING_ID {
                    if let Some(strings) = self.0.iter().find(|s| {
                        s.tag == STRING
                            && s.range.start >= range.end
                            && s.range.end <= plan.end
                            && s.ends.len() == d.len() / 4 + 1
                    }) {
                        let runs = offset_runs(d, &strings.ends);
                        // An unsigned step needs at least one byte per offset.
                        // Use that simple lower bound to avoid trying a second layout.
                        if runs.len() <= d.len() / 4 {
                            plan.push(range, OFFSET_RUNS, &runs)?;
                            continue;
                        }
                    }
                }
                if let Some((ref dir, ref items)) = directory {
                    match tag {
                        CODE => {
                            let mut bytes = Vec::new();
                            var(&mut bytes, (records.len() - 1) as u32);
                            bytes.extend(encode_code(plan.data, records, Some(dir))?);
                            plan.push(range, DIRECTORY_CODE, &bytes)?;
                            continue;
                        }
                        MEMBERS => {
                            plan.push(range, DIRECTORY_MEMBERS, items)?;
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            let body = match tag {
                FIELD | METHOD => encode_refs(d)?,
                STRING => encode_strings(d)?,
                TYPES | ANNOTATIONS | DIRECTORY | MEMBERS => encode_lists(tag, plan.data, records)?,
                CODE => encode_code(plan.data, records, None)?,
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

// MUTF-8 encodes a UTF-16 code unit with exactly one non-continuation
// byte, also for an encoded NUL or one half of a surrogate pair. Counting
// these bytes is additive even when the prefix ends inside a sequence.
#[inline]
fn units_in(bytes: &[u8]) -> usize {
    let (chunks, rest) = bytes.as_chunks::<8>();
    let mut extra = 0usize;
    for block in chunks {
        let x = u64::from_ne_bytes(*block);
        extra += continuations(x).count_ones() as usize;
    }
    if let Some(&last) = bytes.last_chunk::<8>() {
        if !rest.is_empty() {
            // Count only the suffix that wasn't in a complete chunk.
            let x = u64::from_le_bytes(last) >> ((8 - rest.len()) * 8);
            extra += continuations(x).count_ones() as usize;
        }
    } else {
        for &v in rest {
            extra += usize::from(v & 0xc0 == 0x80);
        }
    }
    bytes.len() - extra
}

// A piecewise translation between physical string starts and the id
// table. Encode runs of equal displacement and a signed step on each change.
// A fully ordered table costs one varint, and outliers stay local.
fn offset_runs(ids: &[u8], starts: &[usize]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut displacement = 0u32;
    let mut run = 0;
    for (&word, &start) in ids.as_chunks::<4>().0.iter().zip(starts) {
        let current = u32::from_le_bytes(word).wrapping_sub(start as u32);
        if current != displacement {
            var(&mut out, run);
            var(&mut out, zigzag(current.wrapping_sub(displacement)));
            displacement = current;
            run = 0;
        }
        run += 1;
    }
    var(&mut out, run);
    out
}

pub(super) fn apply_runs(ids: &mut [u8], runs: &[u8]) -> Result<()> {
    let mut c = Cursor(runs);
    let (words, rest) = ids.as_chunks_mut::<4>();
    let mut at = c.var()? as usize;
    let mut displacement = 0u32;
    if !rest.is_empty() || at > words.len() {
        return Err(invalid("bad DEX offset run"));
    }
    while at < words.len() {
        displacement = displacement.wrapping_add(unzigzag(c.var()?));
        let run = c.var()? as usize;
        if run == 0 || run > words.len() - at {
            return Err(invalid("bad DEX offset span"));
        }
        if displacement != 0 {
            for word in &mut words[at..at + run] {
                *word = u32::from_le_bytes(*word)
                    .wrapping_add(displacement)
                    .to_le_bytes();
            }
        }
        at += run;
    }
    finish(&[c])
}

fn encode_strings(data: &[u8]) -> Result<Vec<u8>> {
    let mut c = Cursor(data);
    let mut prefix = Vec::new();
    let mut tails = Vec::new();
    let mut prev: &[u8] = &[];
    while !c.0.is_empty() {
        c.var()?;
        let (bytes, _) = string_data(&mut c)?;
        let shared = prev.iter().zip(bytes).take_while(|(a, b)| a == b).count();
        var(&mut prefix, shared as u32);
        tails.extend_from_slice(&bytes[shared..]);
        tails.push(0);
        prev = bytes;
    }
    Ok(join(&[prefix, tails]))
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
    let [mut prefix, mut suffix] = columns(src)?;
    let mut sink = Sink { data: dst, pos: 0 };
    let (mut prev, mut size) = (0, 0);
    while !prefix.0.is_empty() {
        if let Some(out) = ids.as_mut() {
            out.integer((base + sink.pos) as u32)?;
        }
        let k = prefix.var()? as usize;
        if k > size {
            return Err(invalid("bad DEX string prefix"));
        }
        let (s, tail_units) = string_data(&mut suffix)?;
        let chars = units_in(&sink.data[prev..prev + k]) + tail_units;
        sink.leb(chars as u32)?;
        if k > sink.data.len() - sink.pos {
            return Err(invalid("oversize DEX string prefix"));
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
    finish(&[prefix, suffix])
}

fn narrow(v: u32) -> Result<u16> {
    v.try_into().map_err(|_| invalid("DEX word overflow"))
}

// A quartet of counts uses two bits per entry. Values >=3 carry
// only their excess in the spill column. Annotation directories use
// three counts and leave the top two bits clear.
fn pack_counts<const M: usize>(cols: &mut [Vec<u8>], counts: [u32; M]) {
    const {
        assert!(M <= 4);
    }
    let mut bits = 0;
    for (i, n) in counts.into_iter().enumerate() {
        bits |= (n.min(3) as u8) << (2 * i);
        if n >= 3 {
            var(&mut cols[1], n - 3);
        }
    }
    cols[0].push(bits);
}

fn unpack_counts<const M: usize>(cols: &mut [Cursor<'_>]) -> Result<[u32; M]> {
    const {
        assert!(M <= 4);
    }
    let mut bits = cols[0].byte()?;
    let mut counts = [0; M];
    for n in &mut counts {
        *n = match bits & 3 {
            3 => cols[1]
                .var()?
                .checked_add(3)
                .ok_or_else(|| invalid("DEX count overflow"))?,
            v => u32::from(v),
        };
        bits >>= 2;
    }
    if bits != 0 {
        return Err(invalid("unused DEX counts"));
    }
    Ok(counts)
}

fn encode_lists(tag: u8, data: &[u8], bounds: &[usize]) -> Result<Vec<u8>> {
    let mut cols: [Vec<u8>; 12] = std::array::from_fn(|_| Vec::new());
    let mut last = [0u32; 4];
    for pair in bounds.windows(2) {
        let mut c = Cursor(&data[pair[0]..pair[1]]);
        match tag {
            TYPES => {
                let n = c.u32()?;
                cols[1].extend_from_slice(c.take(n as usize * 2)?);
                if c.0.len() > 3 {
                    return Err(invalid("invalid type padding"));
                }
                var(&mut cols[0], n << 2 | c.0.len() as u32);
                cols[2].extend_from_slice(c.0);
            }
            ANNOTATIONS => {
                let n = c.u32()?;
                var(&mut cols[0], n);
                for _ in 0..n {
                    delta(&mut cols[1], &mut last[0], c.u32()?);
                }
            }
            DIRECTORY => {
                delta(&mut cols[8], &mut last[3], c.u32()?.rotate_right(2));
                let sizes = [c.u32()?, c.u32()?, c.u32()?];
                pack_counts(&mut cols, sizes);
                for (k, n) in sizes.into_iter().enumerate() {
                    let mut prev = 0u32;
                    for _ in 0..n {
                        let v = c.u32()?;
                        var(&mut cols[2 + k], v.wrapping_sub(prev));
                        prev = v;
                        delta(&mut cols[5 + k], &mut last[k], c.u32()?.rotate_right(2));
                    }
                }
            }
            MEMBERS => {
                let sizes = [c.var()?, c.var()?, c.var()?, c.var()?];
                pack_counts(&mut cols, sizes);
                for (k, n) in sizes.into_iter().enumerate() {
                    for _ in 0..n {
                        var(&mut cols[2 + k], c.var()?);
                        var(&mut cols[6 + k], c.var()?);
                        if k >= 2 {
                            delta(&mut cols[8 + k], &mut last[k], c.var()?.rotate_right(2));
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
    let mut cols = columns::<12>(src)?;
    let mut last = [0u32; 4];
    let mut out = Sink { data: dst, pos: 0 };
    while !cols[0].0.is_empty() {
        match tag {
            TYPES => {
                let header = cols[0].var()?;
                let n = header >> 2;
                out.integer(n)?;
                if n as usize > cols[1].0.len() / 2 {
                    return Err(invalid("truncated DEX type list"));
                }
                out.copy(cols[1].take(n as usize * 2)?)?;
                out.copy(cols[2].take((header & 3) as usize)?)?;
            }
            ANNOTATIONS => {
                let n = cols[0].var()?;
                out.integer(n)?;
                for _ in 0..n {
                    out.integer(undelta(&mut cols[1], &mut last[0])?)?;
                }
            }
            DIRECTORY => {
                out.integer(undelta(&mut cols[8], &mut last[3])?.rotate_left(2))?;
                let sizes = unpack_counts::<3>(&mut cols)?;
                for n in sizes {
                    out.integer(n)?;
                }
                for (k, n) in sizes.into_iter().enumerate() {
                    let mut prev = 0u32;
                    for _ in 0..n {
                        prev = prev.wrapping_add(cols[2 + k].var()?);
                        out.integer(prev)?;
                        out.integer(undelta(&mut cols[5 + k], &mut last[k])?.rotate_left(2))?;
                    }
                }
            }
            MEMBERS => {
                let sizes = unpack_counts::<4>(&mut cols)?;
                for n in sizes {
                    out.leb(n)?;
                }
                for (k, n) in sizes.into_iter().enumerate() {
                    for _ in 0..n {
                        out.leb(cols[2 + k].var()?)?;
                        out.leb(cols[6 + k].var()?)?;
                        if k >= 2 {
                            out.leb(undelta(&mut cols[8 + k], &mut last[k])?.rotate_left(2))?;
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
    // Physical use-site column, distinct from the logical reference kind.
    site: u8,
}

static OPCODES: [Opcode; 256] = {
    let mut table = [const {
        Opcode {
            units: 0,
            reference: 0,
            column: 0,
            site: 0,
        }
    }; 256];
    let mut i = 0;
    while i < table.len() {
        let op = i as u8;
        if operand(op) != OPS {
            assert!(matches!(fixed_width(op), 2 | 3));
        }
        table[i] = Opcode {
            units: fixed_width(op),
            reference: operand(op) as u8,
            column: operands::lane(op) as u8,
            site: site_column(op) as u8,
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
const FREF: usize = TYPE + 5;
const MREF: usize = FREF + 1;
// Four field use sites (get/put, static/instance), five invocation
// families. A range invocation uses its corresponding non-range column.
const N: usize = FREF + 9;
#[inline]
const fn member_column(op: u8) -> usize {
    if op <= 0x6d {
        FREF + ((op - 0x52) / 7) as usize
    } else {
        FREF + 4 + ((op - 0x6e) % 6) as usize
    }
}

const fn site_column(op: u8) -> usize {
    match op {
        0x1a => STR,
        0x1c => TYPE,            // const-class
        0x1f => TYPE + 1,        // check-cast
        0x20 => TYPE + 2,        // instance-of
        0x22 => TYPE + 3,        // new-instance
        0x23..=0x25 => TYPE + 4, // arrays
        _ if matches!(operand(op), FREF | MREF) => member_column(op),
        _ => OPS,
    }
}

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
    ctx: Option<&directory::Directory<'_>>,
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
        // CompactDex-style four nibbles. Fifteen escapes into separate
        // columns so the directory can skip all but the try count.
        let mut packed = 0u16;
        for (i, v) in [regs.wrapping_sub(ins), ins, outs, tries]
            .into_iter()
            .enumerate()
        {
            packed = packed << 4 | v.min(15);
            if v >= 15 {
                var(&mut cols[i.max(1)], u32::from(v - 15));
            }
        }
        cols[0].extend(packed.to_le_bytes());
        delta(&mut cols[4], &mut debug, c.u32()?);
        let units = c.u32()?;
        var(&mut cols[5], units);
        let mut recent = directory::Recent::new(ctx, index)?;
        let mut code = Cursor(c.take(units as usize * 2)?);
        while !code.0.is_empty() {
            let left = code.0.len() / 2;
            let h = read16(&mut code)?;
            let len = width(h, code.0, left)?;
            if operands.write(&mut cols[OPS], h, len, &mut code)? {
                continue;
            }
            cols[OPS].extend(h.to_le_bytes());
            let lane = operand(h as u8);
            let rest = if lane == OPS {
                len - 1
            } else {
                let id = read16(&mut code)?;
                let column = usize::from(OPCODES[h as u8 as usize].site);
                if let Some(dir) = ctx.filter(|_| matches!(lane, FREF | MREF)) {
                    recent.emit(dir, lane, id, &mut cols[column]);
                } else {
                    cols[column].extend(id.to_le_bytes());
                }
                if ctx.is_some() {
                    recent.observe(lane, id);
                }
                len - 2
            };
            cols[OPS].extend_from_slice(code.take(rest * 2)?);
        }
        if tries != 0 {
            let k = tries as usize * 8 + (units as usize & 1) * 2;
            cols[6].extend_from_slice(c.take(k)?);
        }
        var(&mut cols[7], c.0.len() as u32);
        cols[if tries == 0 { 8 } else { 9 }].extend_from_slice(c.0);
    }
    if ctx.is_some() {
        directory::label_members(&mut cols)?;
    }
    references::pack(&mut cols, ctx.is_some());
    cols[OPS] = operands.finish(std::mem::take(&mut cols[OPS]));
    Ok(join(&cols))
}

fn size_field(bits: u16, spill: &mut Cursor<'_>) -> Result<u16> {
    match bits & 15 {
        15 => narrow(spill.var()?)?
            .checked_add(15)
            .ok_or_else(|| invalid("DEX code size overflow")),
        n => Ok(n),
    }
}

fn restore_code(src: &[u8], dst: &mut [u8], ctx: Option<&directory::Directory<'_>>) -> Result<()> {
    let mut cols = columns::<N>(src)?;
    let labels = if ctx.is_some() {
        directory::member_tables(&mut cols)?
    } else {
        [&[][..]; N - FREF]
    };
    let mut references = references::Reader::open(&mut cols, ctx.is_some())?;
    let mut operands = operands::Decoder::open(&mut cols[OPS])?;
    // Keep the opcode cursor separate from indexed operand columns. It is
    // advanced for every instruction and checked alongside all other lanes.
    let mut ops = cols[OPS];
    let mut out = Sink { data: dst, pos: 0 };
    let mut debug = 0;
    let mut index = 0;
    while !cols[0].0.is_empty() {
        let packed = read16(&mut cols[0])?;
        let locals = size_field(packed >> 12, &mut cols[1])?;
        let ins = size_field(packed >> 8, &mut cols[1])?;
        let outs = size_field(packed >> 4, &mut cols[2])?;
        let tries = size_field(packed, &mut cols[3])?;
        for v in [locals.wrapping_add(ins), ins, outs, tries] {
            out.copy(&v.to_le_bytes())?;
        }
        out.integer(undelta(&mut cols[4], &mut debug)?)?;
        let units = cols[5].var()?;
        out.integer(units)?;
        let mut recent = directory::Recent::new(ctx, index)?;
        index += 1;
        let mut left = units as usize;
        if left > (out.data.len() - out.pos) / 2 {
            return Err(invalid("oversized DEX code item"));
        }
        while left != 0 {
            let used = operands.read(&mut ops, left, &mut out)?;
            if used != 0 {
                left -= used;
                continue;
            }
            let op = ops
                .0
                .first()
                .copied()
                .ok_or_else(|| invalid("missing DEX opcode"))?;
            let spec = &OPCODES[op as usize];
            let lane = usize::from(spec.reference);
            let len = if spec.units == 0 {
                let mut peek = ops;
                let head = read16(&mut peek)?;
                variable_width(head, peek.0, left)?
            } else {
                usize::from(spec.units)
            };
            if len > left {
                return Err(invalid("DEX instruction overrun"));
            }
            // Commit a single complete instruction. Two- and three-unit
            // references both put their id in the second code unit.
            if lane == OPS {
                match len {
                    1 => out.copy(ops.take(2)?)?,
                    2 => out.copy(ops.take(4)?)?,
                    3 => out.copy(ops.take(6)?)?,
                    _ => out.copy(ops.take(2 * len)?)?,
                }
            } else {
                let column = usize::from(spec.site);
                let id = if let Some(dir) = ctx.filter(|_| matches!(lane, FREF | MREF)) {
                    recent.read(dir, lane, &mut cols[column], labels[column - FREF])?
                } else {
                    references.read(column, &mut cols[column])?
                };
                if ctx.is_some() {
                    recent.observe(lane, id);
                }
                let [a, b] = id.to_le_bytes();
                if len == 2 {
                    let inst = ops.take(2)?;
                    out.copy(&[inst[0], inst[1], a, b])?;
                } else {
                    let inst = ops.take(4)?;
                    out.copy(&[inst[0], inst[1], a, b, inst[2], inst[3]])?;
                }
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
    operands.finish()?;
    references.finish()?;
    cols[OPS] = ops;
    out.finish()?;
    finish(&cols)
}

pub(super) fn restore(tag: u8, src: &[u8], dst: &mut [u8]) -> Result<()> {
    match tag {
        STRING_ID | TYPE_ID | PROTO | CLASS => restore_table(tag, src, dst),
        FIELD | METHOD => restore_refs(src, dst),
        TYPES | ANNOTATIONS | DIRECTORY | MEMBERS => restore_lists(tag, src, dst),
        CODE => restore_code(src, dst, None),
        _ => Err(invalid("invalid DEX filter")),
    }
}

#[cfg(test)]
mod tests;

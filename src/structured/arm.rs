//! AArch64 ELF. Normalize PC-relative calls, split ADRP/low immediates,
//! and try a packet-local dictionary and optional instruction operand columns.
mod operands;
use super::{columns, dword, finish, join, lanes, read16, unzigzag, view, word, zigzag, Plan};
use crate::bytes::{invalid, var, Cursor, Result};
pub(crate) use operands::PROFILES;
use std::collections::BTreeMap;
use std::ops::Range;

const TEXT: u8 = 32;
const EH: u8 = 33;
const SPLIT_TEXT: u8 = 34;
const MASK: u32 = 0x03ff_ffff;
const BL: u32 = 0x9400_0000;
const B: u32 = 0x1400_0000;

struct Section {
    range: Range<usize>,
    addr: u32,
    frames: Vec<usize>,
}
pub(crate) struct Layout(Vec<Section>);

fn wide(d: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(view(d, at, 8)?.try_into().unwrap()))
}
fn offset(d: &[u8], at: usize) -> Result<usize> {
    wide(d, at)?
        .try_into()
        .map_err(|_| invalid("ELF address overflow"))
}

impl Layout {
    pub(super) fn parse(data: &[u8]) -> Result<Self> {
        if !data.starts_with(b"\x7fELF\x02\x01") || word(data, 18)? != 183 {
            return Err(invalid("expected AArch64 ELF"));
        }
        let sh = offset(data, 40)?;
        let width = word(data, 58)? as usize;
        let count = word(data, 60)? as usize;
        let names = word(data, 62)? as usize;
        if sh == 0 || width < 64 || names >= count {
            return Err(invalid("missing ELF section table"));
        }
        let table = view(data, sh, width * count)?;
        let strtab = &table[names * width..];
        let strings = view(data, offset(strtab, 24)?, offset(strtab, 32)?)?;
        let mut sections = Vec::new();
        let mut code = false;
        for row in table.chunks_exact(width) {
            if dword(row, 4)? != 1 {
                continue;
            }
            let exec = wide(row, 8)? & 4 != 0;
            if !exec
                && !strings
                    .get(dword(row, 0)? as usize..)
                    .is_some_and(|s| s.starts_with(b".eh_frame\0"))
            {
                continue;
            }
            let at = offset(row, 24)?;
            let n = offset(row, 32)?;
            let addr = wide(row, 16)? as u32;
            if n < 4 || !at.is_multiple_of(4) || !addr.is_multiple_of(4) {
                continue;
            }
            let section = view(data, at, n)?;
            let mut end = at + (n & !3);
            let mut frames = Vec::new();
            if exec {
                code = true;
            } else {
                frames.push(at);
                let mut pos = 0;
                while n - pos >= 8 {
                    let len = dword(section, pos)? as usize;
                    if len < 4 || len > n - pos - 4 || (dword(section, pos + 4)? != 0 && len < 12) {
                        break;
                    }
                    pos += len + 4;
                    frames.push(at + pos);
                }
                if frames.len() < 2 {
                    continue;
                }
                end = at + pos;
            }
            sections.push(Section {
                range: at..end,
                addr,
                frames,
            });
        }
        sections.sort_unstable_by_key(|s| s.range.start);
        if !code
            || sections
                .windows(2)
                .any(|s| s[0].range.end > s[1].range.start)
        {
            return Err(invalid("missing or overlapping ELF code"));
        }
        Ok(Self(sections))
    }

    pub(super) fn encode(&self, plan: &mut Plan<'_>) -> Result<()> {
        for section in &self.0 {
            let start = plan.pos.max(section.range.start);
            let end = plan.end.min(section.range.end);
            if start >= end {
                continue;
            }
            if !section.frames.is_empty() {
                let lo = section.frames.partition_point(|&x| x < start);
                let hi = section.frames.partition_point(|&x| x <= end);
                if hi <= lo + 1 {
                    continue;
                }
                let bounds = &section.frames[lo..hi];
                let range = bounds[0]..bounds[bounds.len() - 1];
                let bytes = encode_eh(plan.data, bounds)?;
                plan.push(range, EH, &bytes)?;
                continue;
            }
            let range = start.next_multiple_of(4)..(end & !3);
            if range.is_empty() {
                continue;
            }
            let code = &plan.data[range.clone()];
            let pc = section
                .addr
                .wrapping_add((range.start - section.range.start) as u32);
            let mut best = encode_text(code, pc, &BTreeMap::new())?;
            let dict = dictionary(code, pc);
            if !dict.is_empty() {
                let alt = encode_text(code, pc, &dict)?;
                if zstd::bulk::compress(&alt, 5)?.len() < zstd::bulk::compress(&best, 5)?.len() {
                    best = alt;
                }
            }
            plan.push(range, TEXT, &best)?;
        }
        Ok(())
    }
}

fn branch(x: u32) -> bool {
    x & 0x7c00_0000 == B
}
fn adrp(x: u32) -> bool {
    x & 0x9f00_0000 == 0x9000_0000
}
fn target(x: u32, pc: u32) -> u32 {
    x.wrapping_add(pc >> 2) & MASK
}

fn dictionary(code: &[u8], pc: u32) -> BTreeMap<u32, u32> {
    let mut refs = BTreeMap::new();
    for (i, w) in code.as_chunks::<4>().0.iter().enumerate() {
        let x = u32::from_le_bytes(*w);
        if branch(x) {
            let dest = target(x, pc.wrapping_add(i as u32 * 4));
            *refs.entry(dest).or_insert(0u32) += 1;
        }
    }
    refs.retain(|_, n| *n >= 3);
    for (i, index) in refs.values_mut().enumerate() {
        *index = i as u32;
    }
    refs
}

fn put(data: &mut [u8], at: usize, x: u32) {
    data[at..at + 4].copy_from_slice(&x.to_le_bytes());
}

// The pattern is determined entirely by the bits that remain in the
// instruction stream, so forward and inverse traverse exactly the same words.
fn lows(
    code: &mut [u8],
    at: usize,
    reg: u32,
    mut map: impl FnMut(u32) -> Result<u32>,
) -> Result<()> {
    for j in (at + 4..(at + 36).min(code.len())).step_by(4) {
        let w = dword(code, j)?;
        if adrp(w) || w == 0xd65f_03c0 {
            break;
        }
        if w & 0xffc0_0000 == 0x9100_0000 || w & 0x3b00_0000 == 0x3900_0000 {
            if (w >> 5) & 31 == reg {
                let v = map((w >> 10) & 4095)?;
                if v >= 4096 {
                    return Err(invalid("invalid low address"));
                }
                put(code, j, (w & !0x3f_fc00) | v << 10);
            }
            if w & 31 == reg {
                break;
            }
        }
    }
    Ok(())
}

fn encode_text(data: &[u8], base: u32, dict: &BTreeMap<u32, u32>) -> Result<Vec<u8>> {
    let mut code = data.to_vec();
    let [mut table, mut other, mut pages, mut low] = std::array::from_fn(|_| Vec::new());
    for dst in dict.keys() {
        table.extend(dst.to_le_bytes());
    }
    for at in (0..data.len()).step_by(4) {
        let pc = base.wrapping_add(at as u32);
        let w = dword(&code, at)?;
        if branch(w) {
            let dest = target(w, pc);
            let call = w & !MASK == BL;
            if dict.is_empty() {
                if call {
                    put(&mut code, at, BL | dest);
                }
            } else if let Some(&index) = dict.get(&dest) {
                put(&mut code, at, BL | index | if call { 0 } else { 1 << 25 });
            } else if call {
                put(&mut code, at, BL | dict.len() as u32);
                other.extend((w & MASK).to_le_bytes());
            }
        } else if adrp(w) {
            let page = ((w >> 29) & 3) | ((w >> 3) & 0x1f_fffc);
            var(&mut pages, (page + (pc >> 12)) & 0x1f_ffff);
            put(&mut code, at, 0x9000_0000 | (w & 31));
            lows(&mut code, at, w & 31, |v| {
                low.extend((v as u16).to_le_bytes());
                Ok(0)
            })?;
        }
    }
    Ok(join(&[
        base.to_le_bytes().to_vec(),
        table,
        other,
        pages,
        low,
        code,
    ]))
}

// Reuse the chosen dictionary, page transform and DEFLATE corrections for
// all trials. In particular, never re-run the match predictor for a profile.
pub(crate) fn split_operands(
    body: &[u8],
    corrections: usize,
    profile: u8,
) -> Result<Option<Vec<u8>>> {
    let mut reader = Cursor(body);
    reader.take(corrections)?;
    let mut pending = body;
    let mut out = Vec::new();
    while !reader.0.is_empty() {
        let start = reader.0.len();
        let tag = reader.byte()?;
        let n = reader.var()?;
        let size = if tag == 0 { n } else { reader.var()? };
        let data = reader.take(size as usize)?;
        if tag == TEXT {
            if let Some(split) = operands::encode(data, profile)? {
                out.extend_from_slice(&pending[..pending.len() - start]);
                out.push(SPLIT_TEXT);
                var(&mut out, n);
                var(&mut out, split.len() as u32);
                out.extend(split);
                pending = reader.0;
            }
        }
    }
    if out.is_empty() {
        return Ok(None);
    }
    out.extend_from_slice(pending);
    Ok(Some(out))
}

fn restore_text<const SPLIT: bool>(src: &[u8], dst: &mut [u8]) -> Result<()> {
    let mut input = Cursor(src);
    let mask = if SPLIT { input.byte()? } else { 0 };
    let [mut addr, table, mut other, mut pages, mut low, mut code] = lanes(&mut input)?;
    let mut fields = if SPLIT {
        Some(operands::Decoder::open(mask, &mut input)?)
    } else {
        None
    };
    finish(&[input])?;
    let base = addr.u32()?;
    if !table.0.len().is_multiple_of(4) || !dst.len().is_multiple_of(4) {
        return Err(invalid("misaligned AArch64 data"));
    }
    let words = code.take(dst.len())?;
    dst.copy_from_slice(words);
    for (i, bytes) in words.as_chunks::<4>().0.iter().enumerate() {
        let at = i * 4;
        let pc = base.wrapping_add(at as u32);
        let x = u32::from_le_bytes(*bytes);
        if x & !MASK == BL {
            let label = x & MASK;
            let y = if table.0.is_empty() {
                BL | (label.wrapping_sub(pc >> 2) & MASK)
            } else if label as usize == table.0.len() / 4 {
                let v = other.u32()?;
                if v > MASK {
                    return Err(invalid("invalid ARM64 branch"));
                }
                BL | v
            } else {
                let index = label & 0x1ff_ffff;
                let dest = dword(table.0, index as usize * 4)?;
                let opcode = if label & (1 << 25) == 0 { BL } else { B };
                opcode | (dest.wrapping_sub(pc >> 2) & MASK)
            };
            put(dst, at, y);
        } else if adrp(x) {
            let value = pages.var()?;
            if value > 0x1f_ffff {
                return Err(invalid("invalid ARM64 page"));
            }
            let page = value.wrapping_sub(pc >> 12) & 0x1f_ffff;
            put(
                dst,
                at,
                0x9000_0000 | (x & 31) | ((page & 3) << 29) | ((page & !3) << 3),
            );
            lows(dst, at, x & 31, |_| Ok(u32::from(read16(&mut low)?)))?;
        } else if let Some(fields) = &mut fields {
            // ADRP may already have restored a following ADD/load in dst.
            // Its normalized operand is zero. Consume that zero but never
            // overwrite the low address; all other operands are disjoint.
            let bits = fields.bits(x)?;
            if bits != 0 {
                if dword(dst, at)? != x {
                    return Err(invalid("overlapping ARM64 operands"));
                }
                put(dst, at, x | bits);
            }
        }
    }
    if let Some(fields) = fields {
        fields.finish()?;
    }
    finish(&[addr, other, pages, low, code])
}

fn encode_eh(data: &[u8], bounds: &[usize]) -> Result<Vec<u8>> {
    let [mut sizes, mut ids, mut addrs, mut ranges, mut body] = std::array::from_fn(|_| Vec::new());
    let mut prev = 0u32;
    for pair in bounds.windows(2) {
        let mut c = Cursor(&data[pair[0]..pair[1]]);
        let len = c.u32()?;
        var(&mut sizes, len);
        let id = c.u32()?;
        let pos = (pair[0] - bounds[0]) as u32;
        if id == 0 {
            ids.push(0);
        } else {
            ids.push(1);
            var(&mut ids, zigzag(pos.wrapping_sub(id)));
            let a = c.u32()?.wrapping_add(pos);
            let size = c.u32()?;
            var(&mut addrs, zigzag(a.wrapping_sub(prev)));
            var(&mut ranges, size);
            prev = a.wrapping_add(size);
        }
        body.extend_from_slice(c.0);
    }
    Ok(join(&[sizes, ids, addrs, ranges, body]))
}

fn restore_eh(src: &[u8], dst: &mut [u8]) -> Result<()> {
    let [mut sizes, mut ids, mut addrs, mut ranges, mut body] = columns(src)?;
    let mut prev = 0u32;
    let mut pos = 0;
    while pos < dst.len() {
        let len = sizes.var()? as usize;
        let remaining = dst.len() - pos;
        if len < 4 || remaining < 8 || len > remaining - 4 {
            return Err(invalid("invalid unwind record"));
        }
        put(dst, pos, len as u32);
        let prefix = match ids.byte()? {
            0 => {
                put(dst, pos + 4, 0);
                8
            }
            1 if len >= 12 => {
                let id = (pos as u32).wrapping_sub(unzigzag(ids.var()?));
                let addr = prev.wrapping_add(unzigzag(addrs.var()?));
                let size = ranges.var()?;
                put(dst, pos + 4, id);
                put(dst, pos + 8, addr.wrapping_sub(pos as u32));
                put(dst, pos + 12, size);
                prev = addr.wrapping_add(size);
                16
            }
            _ => return Err(invalid("invalid unwind header")),
        };
        let end = pos + 4 + len;
        dst[pos + prefix..end].copy_from_slice(body.take(len + 4 - prefix)?);
        pos = end;
    }
    finish(&[sizes, ids, addrs, ranges, body])
}

pub(super) fn restore(tag: u8, src: &[u8], dst: &mut [u8]) -> Result<()> {
    match tag {
        TEXT => restore_text::<false>(src, dst),
        SPLIT_TEXT => restore_text::<true>(src, dst),
        EH => restore_eh(src, dst),
        _ => Err(invalid("unknown ARM64 filter")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_and_dictionary_branches_with_wraparound() {
        let pc = 0xffff_fff0;
        let mut code = Vec::new();
        for w in [
            BL | 4,
            B | 3,
            BL | 2,
            BL | 0x03ff_ffff,
            0xf0ff_ffe0,
            0x913f_fc01,
            0xf940_8402,
            0xd65f_03c0,
        ] {
            code.extend(w.to_le_bytes());
        }
        let dict = dictionary(&code, pc);
        assert_eq!(dict.len(), 1);
        for refs in [BTreeMap::new(), dict] {
            let encoded = encode_text(&code, pc, &refs).unwrap();
            let mut dst = vec![0; code.len()];
            restore_text::<false>(&encoded, &mut dst).unwrap();
            assert_eq!(code, dst);
            for n in 0..encoded.len() {
                assert!(restore_text::<false>(&encoded[..n], &mut dst).is_err());
            }
        }
    }

    #[test]
    fn split_fields_preserve_dictionary_and_paired_low_addresses() {
        let pc = 0x1000;
        let code: Vec<_> = [
            BL | 4,
            B | 3,
            BL | 2,
            B | MASK,
            0x9000_0001,
            0xf940_8422, // LDR from x1, low address has already been extracted
            0x913f_fc21, // ADD x1, x1 with another low address
            0xf940_8422, // outside the pair, a normal load offset
            0x54ff_ffeb,
            0xd2bf_ffe0,
            0xd65f_03c0,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let dict = dictionary(&code, pc);
        assert_eq!(dict.len(), 1);
        let text = encode_text(&code, pc, &dict).unwrap();
        for &profile in PROFILES {
            let split = operands::encode(&text, profile).unwrap().unwrap();
            let mut out = vec![0; code.len()];
            restore_text::<true>(&split, &mut out).unwrap();
            assert_eq!(out, code);
            for n in 0..split.len() {
                assert!(restore_text::<true>(&split[..n], &mut out).is_err());
            }
            let mut extra = split;
            extra.push(1);
            assert!(restore_text::<true>(&extra, &mut out).is_err());
        }
    }

    #[test]
    fn split_only_replaces_text_in_a_mixed_plan() {
        let mut data = vec![0xab; 8];
        for _ in 0..2 {
            data.extend(0x54ff_ffe1u32.to_le_bytes());
            data.extend([0xcd; 4]);
        }
        let mut plan = Plan {
            data: &data,
            pos: 0,
            end: data.len(),
            out: vec![0xff; 5],
        };
        for i in [8, 16] {
            let text = encode_text(&data[i..i + 4], i as u32, &BTreeMap::new()).unwrap();
            plan.push(i..i + 4, TEXT, &text).unwrap();
        }
        plan.raw(data.len()).unwrap();
        let alt = split_operands(&plan.out, 5, PROFILES[0]).unwrap().unwrap();
        assert_eq!(&alt[..5], &[0xff; 5]);
        let mut out = vec![0; data.len()];
        super::super::restore(&alt[5..], &mut out).unwrap();
        assert_eq!(out, data);
        assert!(split_operands(&alt, 5, PROFILES[0]).unwrap().is_none());
    }

    #[test]
    fn unwind_records_include_indices_outside_the_fragment() {
        let frames = [
            8u32,
            0,
            0xfeed,
            16,
            16,
            0xffff_fffe,
            12,
            0x9876,
            12,
            36,
            44,
            48,
        ];
        let data: Vec<_> = frames.into_iter().flat_map(u32::to_le_bytes).collect();
        for bounds in [&[0, 12, 32, 48][..], &[12, 32, 48]] {
            let body = encode_eh(&data, bounds).unwrap();
            let src = &data[bounds[0]..];
            let mut out = vec![0; src.len()];
            restore_eh(&body, &mut out).unwrap();
            assert_eq!(src, out);
        }
    }
}

//! AArch64 ELF. Separate B/BL targets and ADRP pages from instruction words.
//! Other immediate fields are independent of both earlier and later instructions.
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
                    if len < 4
                        || len == u32::MAX as usize
                        || len > n - pos - 4
                        || (dword(section, pos + 4)? != 0 && len < 12)
                    {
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
            let mut best = encode_text(code, pc, &[])?;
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

// The top six opcode bits stay in the instruction, including the link bit.
// Targets are word addresses modulo 2^26. A plain jump usually has a small
// relative displacement; a call frequently repeats an absolute destination.
fn branch(w: u32) -> bool {
    w & 0x7c00_0000 == B
}
fn adrp(w: u32) -> bool {
    w & 0x9f00_0000 == PAGE
}

fn target(w: u32, pc: u32) -> u32 {
    ((w & MASK) + (pc >> 2)) & MASK
}

fn inline(w: u32, destination: u32) -> u32 {
    if w & !MASK == BL {
        destination
    } else {
        zigzag(((w << 6) as i32 >> 6) as u32)
    }
}

fn var_width(n: u32) -> usize {
    (32 - n.leading_zeros()).max(1).div_ceil(7) as usize
}

// A label is stored in the immediate field. Rank proposals by the number
// of bytes saved in the two literal streams, then delta-code in address order.
// Zero is reserved for a literal. Never allocate more than 256 KiB to lookups.
const MAX_LABELS: usize = u16::MAX as usize;
const _: () = assert!(MAX_LABELS * size_of::<u32>() <= super::SCRATCH);

fn dictionary(code: &[u8], pc: u32) -> Vec<u32> {
    let mut savings = BTreeMap::<u32, usize>::new();
    for (i, bytes) in code.as_chunks::<4>().0.iter().enumerate() {
        let w = u32::from_le_bytes(*bytes);
        if branch(w) {
            let dest = target(w, pc.wrapping_add(i as u32 * 4));
            *savings.entry(dest).or_default() += var_width(inline(w, dest)) - 1;
        }
    }
    let mut ranked: Vec<_> = savings.into_iter().filter(|&(_, gain)| gain > 4).collect();
    if ranked.len() > MAX_LABELS {
        ranked.select_nth_unstable_by_key(MAX_LABELS, |&(dest, gain)| {
            (std::cmp::Reverse(gain), dest)
        });
        ranked.truncate(MAX_LABELS);
        ranked.sort_unstable_by_key(|v| v.0);
    }
    ranked.into_iter().map(|(dest, _)| dest).collect()
}

fn read_dictionary(mut table: Cursor<'_>, words: usize) -> Result<Vec<u32>> {
    let count = table.var()? as usize;
    if count > MAX_LABELS || count > words || count > table.0.len() {
        return Err(invalid("invalid ARM64 label count"));
    }
    let mut targets = Vec::new();
    targets
        .try_reserve_exact(count)
        .map_err(|_| std::io::ErrorKind::OutOfMemory)?;
    let mut last = 0;
    for i in 0..count {
        let gap = table.var()?;
        if (gap == 0 && i > 0) || gap > MASK - last {
            return Err(invalid("invalid ARM64 target gap"));
        }
        last += gap;
        targets.push(last);
    }
    finish(&[table])?;
    Ok(targets)
}

fn put(data: &mut [u8], at: usize, x: u32) {
    data[at..at + 4].copy_from_slice(&x.to_le_bytes());
}

const PAGE: u32 = 0x9000_0000;
const PAGE_MASK: u32 = (1 << 21) - 1;

fn encode_text(data: &[u8], base: u32, dict: &[u32]) -> Result<Vec<u8>> {
    let mut code = data.to_vec();
    let [mut table, mut jumps, mut calls, mut pages] = std::array::from_fn(|_| Vec::new());
    var(&mut table, dict.len() as u32);
    let mut prior = 0;
    for &dest in dict {
        var(&mut table, dest - prior);
        prior = dest;
    }
    for (i, slot) in code.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let pc = base.wrapping_add(i as u32 * 4);
        let w = u32::from_le_bytes(*slot);
        if branch(w) {
            let dest = target(w, pc);
            let label = match dict.binary_search(&dest) {
                Ok(index) => index as u32 + 1,
                Err(_) => {
                    let dst = if w & !MASK == BL {
                        &mut calls
                    } else {
                        &mut jumps
                    };
                    var(dst, inline(w, dest));
                    0
                }
            };
            *slot = ((w & !MASK) | label).to_le_bytes();
        } else if adrp(w) {
            // A64 ADRP concatenates immhi[18:0] and immlo[1:0]. No later
            // instruction is inspected or modified to recover this operand.
            let hi = (w >> 5) & 0x7ffff;
            let lo = (w >> 29) & 3;
            let absolute = (pc >> 12).wrapping_add((hi << 2) | lo);
            var(&mut pages, absolute & PAGE_MASK);
            *slot = (PAGE | (w & 31)).to_le_bytes();
        }
    }
    Ok(join(&[
        base.to_le_bytes().to_vec(),
        table,
        jumps,
        calls,
        pages,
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
    if reader.byte()? != super::SCHEMA {
        return Err(invalid("unsupported ARM64 layout version"));
    }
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

// Most immediates fit in one to three ULEB bytes. Use a single range
// check there. The standard reader handles short tails and longer values.
#[inline(always)]
fn immediate(src: &mut Cursor<'_>) -> Result<u32> {
    let data = src.0;
    if let Some(&[a, b, c]) = data.first_chunk::<3>() {
        if a < 128 {
            src.0 = &data[1..];
            return Ok(u32::from(a));
        }
        let lo = u32::from(a & 127);
        if b < 128 {
            src.0 = &data[2..];
            return Ok(lo | (u32::from(b) << 7));
        }
        if c < 128 {
            src.0 = &data[3..];
            return Ok(lo | (u32::from(b & 127) << 7) | (u32::from(c) << 14));
        }
    }
    src.var()
}

fn restore_text<const SPLIT: bool>(src: &[u8], dst: &mut [u8]) -> Result<()> {
    let mut input = Cursor(src);
    let mask = if SPLIT { input.byte()? } else { 0 };
    let [mut addr, table, mut jumps, mut calls, mut pages, mut code] = lanes(&mut input)?;
    let mut fields = if SPLIT {
        Some(operands::Decoder::open(mask, &mut input)?)
    } else {
        None
    };
    finish(&[input])?;
    let base = addr.u32()?;
    if base & 3 != 0 || !dst.len().is_multiple_of(4) {
        return Err(invalid("misaligned AArch64 data"));
    }
    let words = code.take(dst.len())?;
    let targets = read_dictionary(table, dst.len() / 4)?;
    let output = dst.as_chunks_mut::<4>().0;
    for (i, (slot, bytes)) in output.iter_mut().zip(words.as_chunks::<4>().0).enumerate() {
        let pc = base.wrapping_add(i as u32 * 4);
        let w = u32::from_le_bytes(*bytes);
        let bits = if branch(w) {
            let label = (w & MASK) as usize;
            let value = if label != 0 {
                let address = targets
                    .get(label - 1)
                    .ok_or_else(|| invalid("invalid ARM64 label"))?;
                address.wrapping_sub(pc >> 2) & MASK
            } else {
                let call = w == BL;
                let literal = if call {
                    immediate(&mut calls)?
                } else {
                    immediate(&mut jumps)?
                };
                if literal > MASK {
                    return Err(invalid("invalid ARM64 branch displacement"));
                }
                if call {
                    literal.wrapping_sub(pc >> 2) & MASK
                } else {
                    unzigzag(literal) & MASK
                }
            };
            *slot = ((w & !MASK) | value).to_le_bytes();
            continue;
        } else if adrp(w) {
            let absolute = immediate(&mut pages)?;
            if absolute > PAGE_MASK || w & !31 != PAGE {
                return Err(invalid("invalid ARM64 page"));
            }
            let delta = absolute.wrapping_sub(pc >> 12) & PAGE_MASK;
            ((delta & 3) << 29) | ((delta >> 2) << 5)
        } else if let Some(f) = &mut fields {
            f.bits(w)?
        } else {
            0
        };
        *slot = (w | bits).to_le_bytes();
    }
    if let Some(fields) = fields {
        fields.finish()?;
    }
    finish(&[addr, jumps, calls, pages, code])
}

// Treat the first two FDE payload words as bit patterns. PC-relative
// sdata4 is common, but interpreting a different pointer encoding as two
// words is still reversible. CIE bodies and all trailing bytes are opaque.
// Coordinates are relative to this run of complete records. A referenced
// CIE may be outside it. No dereference or state from another run is needed.
fn encode_eh(data: &[u8], bounds: &[usize]) -> Result<Vec<u8>> {
    let [mut headers, mut origins, mut starts, mut spans, mut cies, mut fdes] =
        std::array::from_fn(|_| Vec::new());
    let mut limit = 0u32;
    for pair in bounds.windows(2) {
        let mut c = Cursor(&data[pair[0]..pair[1]]);
        let len = c.u32()?;
        let id = c.u32()?;
        let pos = (pair[0] - bounds[0]) as u32;
        // The high bits store the opaque suffix length. The low bit says
        // whether the record includes the three-word FDE prefix.
        if id == 0 {
            var(&mut headers, (len - 4) << 1);
            cies.extend_from_slice(c.0);
        } else {
            var(&mut headers, ((len - 12) << 1) | 1);
            var(&mut origins, zigzag((pos + 4).wrapping_sub(id)));
            let start = (pos + 8).wrapping_add(c.u32()?);
            let span = c.u32()?;
            var(&mut starts, zigzag(start.wrapping_sub(limit)));
            var(&mut spans, span);
            limit = start.wrapping_add(span);
            fdes.extend_from_slice(c.0);
        }
    }
    Ok(join(&[headers, origins, starts, spans, cies, fdes]))
}

fn restore_eh(src: &[u8], dst: &mut [u8]) -> Result<()> {
    let [mut headers, mut origins, mut starts, mut spans, mut cies, mut fdes] = columns(src)?;
    let mut pos = 0;
    let mut limit = 0u32;
    while pos < dst.len() {
        let h = headers.var()?;
        let is_fde = h & 1 != 0;
        let prefix = if is_fde { 16 } else { 8 };
        let tail = (h >> 1) as usize;
        let total = prefix + tail;
        if total > dst.len() - pos {
            return Err(invalid("invalid unwind record"));
        }
        put(dst, pos, (total - 4) as u32);
        let body = if is_fde {
            let id = (pos as u32 + 4).wrapping_sub(unzigzag(origins.var()?));
            if id == 0 {
                return Err(invalid("missing unwind CIE reference"));
            }
            let start = limit.wrapping_add(unzigzag(starts.var()?));
            let span = spans.var()?;
            put(dst, pos + 4, id);
            put(dst, pos + 8, start.wrapping_sub(pos as u32 + 8));
            put(dst, pos + 12, span);
            limit = start.wrapping_add(span);
            fdes.take(tail)?
        } else {
            put(dst, pos + 4, 0);
            cies.take(tail)?
        };
        dst[pos + prefix..pos + total].copy_from_slice(body);
        pos += total;
    }
    finish(&[headers, origins, starts, spans, cies, fdes])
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
mod tests;

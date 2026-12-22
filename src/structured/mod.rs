//! Structured filters operate on the server's view of the entire entry, but
//! each inverse works on one contiguous plaintext slice. All offsets used by
//! a decoder are fragment-local. No prior packet is retained or reread.
pub(crate) mod arm;
mod dex;
pub(crate) const SCRATCH: usize = dex::SCRATCH;
// A distinct, mandatory prefix on every structured span list. Values below
// 0x80 remain section tags, so a decoder cannot mistake a tag for a schema.
pub(crate) const SCHEMA: u8 = 0x81;

use crate::bytes::{invalid, var, Cursor, Result};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Dex,
    Arm64,
}

impl Kind {
    pub(crate) fn from_name(name: &[u8]) -> Option<Self> {
        if name
            .last_chunk::<4>()
            .is_some_and(|s| s.eq_ignore_ascii_case(b".dex"))
        {
            Some(Self::Dex)
        } else if name
            .last_chunk::<3>()
            .is_some_and(|s| s.eq_ignore_ascii_case(b".so"))
        {
            Some(Self::Arm64)
        } else {
            None
        }
    }
}

pub(crate) enum Layout {
    Dex(dex::Layout),
    Arm64(arm::Layout),
}

impl Layout {
    pub fn parse(kind: Kind, data: &[u8]) -> Result<Self> {
        match kind {
            Kind::Dex => dex::Layout::parse(data).map(Self::Dex),
            Kind::Arm64 => arm::Layout::parse(data).map(Self::Arm64),
        }
    }

    pub fn encode(&self, data: &[u8], range: Range<usize>) -> Result<Vec<u8>> {
        let mut plan = Plan {
            data,
            pos: range.start,
            end: range.end,
            out: vec![SCHEMA],
        };
        match self {
            Self::Dex(d) => d.encode(&mut plan)?,
            Self::Arm64(a) => a.encode(&mut plan)?,
        }
        plan.raw(range.end)?;
        Ok(plan.out)
    }
}

struct Plan<'a> {
    data: &'a [u8],
    pos: usize,
    end: usize,
    out: Vec<u8>,
}

impl Plan<'_> {
    fn raw(&mut self, end: usize) -> Result<()> {
        if end < self.pos || end > self.end {
            return Err(invalid("overlapping structured sections"));
        }
        if end > self.pos {
            self.out.push(0);
            var(&mut self.out, (end - self.pos) as u32);
            self.out.extend_from_slice(&self.data[self.pos..end]);
            self.pos = end;
        }
        Ok(())
    }
    fn push(&mut self, range: Range<usize>, tag: u8, body: &[u8]) -> Result<()> {
        self.raw(range.start)?;
        if range.is_empty() || range.end > self.end {
            return Err(invalid("bad section length"));
        }
        self.out.push(tag);
        var(&mut self.out, range.len() as u32);
        var(&mut self.out, body.len() as u32);
        self.out.extend_from_slice(body);
        self.pos = range.end;
        Ok(())
    }
}

pub(crate) fn restore(body: &[u8], dst: &mut [u8]) -> Result<()> {
    let mut body = Cursor(body);
    let mut pos = 0;
    let mut string_ids = None;
    let mut pending: Option<(u8, Range<usize>, &[u8])> = None;
    let mut seen_directory = false;
    if body.byte()? != SCHEMA {
        return Err(invalid("unsupported structured layout version"));
    }
    while pos < dst.len() {
        let tag = body.byte()?;
        let size = body.var()? as usize;
        if size == 0 || size > dst.len() - pos {
            return Err(invalid("invalid structured span"));
        }
        let (front, tail) = dst.split_at_mut(pos);
        let out = &mut tail[..size];
        if tag == 0 {
            out.copy_from_slice(body.take(size)?);
        } else {
            let n = body.var()? as usize;
            let bytes = body.take(n)?;
            match tag {
                dex::OFFSET_RUNS
                    if !bytes.is_empty() && size.is_multiple_of(4) && string_ids.is_none() =>
                {
                    out.fill(0);
                    string_ids = Some((pos..pos + size, bytes));
                }
                dex::STRING => {
                    if let Some((range, runs)) = string_ids.take() {
                        let ids = &mut front[range];
                        dex::restore_strings(bytes, out, Some(ids), pos)?;
                        dex::apply_runs(ids, runs)?;
                    } else {
                        dex::restore_strings(bytes, out, None, pos)?;
                    }
                }
                dex::DIRECTORY_MEMBERS | dex::DIRECTORY_CODE => {
                    if seen_directory {
                        return Err(invalid("duplicate DEX directory"));
                    }
                    // Borrow both sections directly from the same decoded record.
                    // No seeking, gap buffer or lookahead across records is needed.
                    if let Some((first, range, earlier)) = pending.take() {
                        use dex::directory::Span;
                        if (first == dex::DIRECTORY_MEMBERS) == (tag == dex::DIRECTORY_MEMBERS) {
                            return Err(invalid("mismatched DEX directory spans"));
                        }
                        let (before, prior) = front.split_at_mut(range.start);
                        let a = Span {
                            pos: range.start,
                            body: earlier,
                            dst: &mut prior[..range.len()],
                        };
                        let b = Span {
                            pos,
                            body: bytes,
                            dst: out,
                        };
                        let (code, items) = if first == dex::DIRECTORY_MEMBERS {
                            (b, a)
                        } else {
                            (a, b)
                        };
                        dex::directory::restore(before, code, items)?;
                        seen_directory = true;
                    } else {
                        pending = Some((tag, pos..pos + size, bytes));
                    }
                }
                1..=31 => dex::restore(tag, bytes, out)?,
                32..=34 => arm::restore(tag, bytes, out)?,
                _ => return Err(invalid("unknown structured filter")),
            }
        }
        pos += size;
    }
    if pending.is_some() {
        return Err(invalid("incomplete DEX directory"));
    }
    if string_ids.is_some() {
        return Err(invalid("missing DEX string data"));
    }
    finish(&[body])
}

pub(crate) fn put_lanes(out: &mut Vec<u8>, data: &[&[u8]]) {
    for bytes in data {
        var(out, bytes.len() as u32);
        out.extend_from_slice(bytes);
    }
}

pub(crate) fn lanes<'a, const N: usize>(src: &mut Cursor<'a>) -> Result<[Cursor<'a>; N]> {
    let mut fields = [Cursor(&[]); N];
    for field in &mut fields {
        let n = src.var()? as usize;
        *field = Cursor(src.take(n)?);
    }
    Ok(fields)
}

fn columns<const N: usize>(src: &[u8]) -> Result<[Cursor<'_>; N]> {
    let mut c = Cursor(src);
    let cols = lanes(&mut c)?;
    finish(&[c])?;
    Ok(cols)
}

fn join<const N: usize>(fields: &[Vec<u8>; N]) -> Vec<u8> {
    let mut out = Vec::new();
    for field in fields {
        var(&mut out, field.len() as u32);
        out.extend_from_slice(field);
    }
    out
}

pub(crate) fn finish(src: &[Cursor<'_>]) -> Result<()> {
    if src.iter().any(|v| !v.0.is_empty()) {
        return Err(invalid("unused structured data"));
    }
    Ok(())
}

fn view(data: &[u8], at: usize, n: usize) -> Result<&[u8]> {
    data.get(at..)
        .and_then(|tail| tail.get(..n))
        .ok_or_else(|| invalid("invalid section range"))
}
fn word(data: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(view(data, at, 2)?.try_into().unwrap()))
}
fn dword(data: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(view(data, at, 4)?.try_into().unwrap()))
}
fn read16(c: &mut Cursor<'_>) -> Result<u16> {
    Ok(u16::from_le_bytes(c.take(2)?.try_into().unwrap()))
}
fn zigzag(v: u32) -> u32 {
    (v << 1) ^ ((v as i32 >> 31) as u32)
}
fn unzigzag(v: u32) -> u32 {
    (v >> 1) ^ (0u32.wrapping_sub(v & 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_records_require_a_known_layout_and_complete_pairs() {
        let mut out = [0u8; 2];
        for blob in [
            &[0u8, 2, 10, 20][..],
            &[SCHEMA + 1, 0, 2, 10, 20],
            &[SCHEMA, 0, 2, 10, 20, 0],
            &[SCHEMA, dex::OFFSET_RUNS, 2, 0],
            &[SCHEMA, dex::DIRECTORY_MEMBERS, 2, 0],
            &[SCHEMA, dex::DIRECTORY_CODE, 2, 0],
            &[SCHEMA, dex::DIRECTORY_CODE, 1, 0, dex::DIRECTORY_CODE, 1, 0],
            &[
                SCHEMA,
                dex::DIRECTORY_MEMBERS,
                1,
                0,
                dex::DIRECTORY_MEMBERS,
                1,
                0,
            ],
        ] {
            assert_eq!(
                restore(blob, &mut out).unwrap_err().kind(),
                std::io::ErrorKind::InvalidData
            );
        }
        restore(&[SCHEMA, 0, 2, 10, 20], &mut out).unwrap();
        assert_eq!(out, [10, 20]);
    }
}

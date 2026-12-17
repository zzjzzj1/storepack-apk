//! Structured filters operate on the server's view of the entire entry, but
//! each inverse works on one contiguous plaintext slice. All offsets used by
//! a decoder are fragment-local. No prior packet is retained or reread.
pub(crate) mod arm;
mod dex;
pub(crate) const SCRATCH: usize = dex::SCRATCH;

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

    pub fn encode(&self, data: &[u8], range: Range<usize>, split: bool) -> Result<Vec<u8>> {
        let mut plan = Plan {
            data,
            pos: range.start,
            end: range.end,
            out: Vec::new(),
        };
        match self {
            Self::Dex(d) => d.encode(&mut plan, split)?,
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
    let mut linked = false;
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
                dex::IMPLICIT_IDS if bytes.is_empty() && string_ids.is_none() => {
                    out.fill(0);
                    string_ids = Some(pos..pos + size);
                }
                dex::STRING => {
                    let ids = string_ids.take().map(|range| &mut front[range]);
                    dex::restore_strings(bytes, out, ids, pos)?;
                }
                dex::LINKED | dex::SPLIT_LINKED if linked => {
                    return Err(invalid("duplicate linked DEX section"))
                }
                1..=31 => {
                    linked |= matches!(tag, dex::LINKED | dex::SPLIT_LINKED);
                    dex::restore(tag, bytes, front, out)?;
                }
                32..=34 => arm::restore(tag, bytes, out)?,
                _ => return Err(invalid("unknown structured filter")),
            }
        }
        pos += size;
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

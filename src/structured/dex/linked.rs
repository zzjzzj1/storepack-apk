//! When the referenced tables, code and class data are in one packet, encode
//! offsets as ordinal numbers and instance references relative to the receiver
//! type. Neither feature introduces cross-packet state.
use super::{
    columns, encode_code, finish, join, narrow, read16, restore_code, Section, Sink, FREF, MREF, N,
};
use crate::bytes::{invalid, var, Cursor, Result};
use crate::structured::{dword, view, word};
use std::io;

const LIMIT: usize = 1 << 16;
const STATIC: u32 = 1 << 16;
const UNKNOWN: u16 = u16::MAX;
pub(crate) const SCRATCH: usize = 2 * LIMIT * 4;

fn table(front: &[u8], at: usize, width: usize) -> Result<&[u8]> {
    let n = dword(front, at)? as usize;
    if n > LIMIT {
        return Err(invalid("DEX table too large"));
    }
    view(front, dword(front, at + 4)? as usize, n * width)
}

fn words(n: usize) -> Result<Vec<u32>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    v.resize(n, 0);
    Ok(v)
}

pub(super) struct Context<'a> {
    front: &'a [u8],
    fields: &'a [u8],
    methods: &'a [u8],
    protos: &'a [u8],
    classes: &'a [u8],
    owners: Vec<u32>,
    // First used for code item offsets. Reused for two u16 member bases
    // per receiver type once the class data has been reconstructed.
    index: Vec<u32>,
}

impl<'a> Context<'a> {
    fn new(front: &'a [u8], count: usize) -> Result<Self> {
        if count == 0 || count > LIMIT {
            return Err(invalid("invalid code item count"));
        }
        Ok(Self {
            front,
            fields: table(front, 80, 8)?,
            methods: table(front, 88, 8)?,
            protos: table(front, 72, 12)?,
            classes: table(front, 96, 32)?,
            owners: words(count)?,
            index: words(LIMIT)?,
        })
    }
    fn member_bases(&mut self, off: usize) -> Result<[u32; 2]> {
        loop {
            let header = view(self.classes, 0, 32)?;
            self.classes = &self.classes[32..];
            let class_data = dword(header, 24)? as usize;
            if class_data == 0 {
                continue;
            }
            if class_data != off {
                return Err(invalid("nonsequential DEX class data"));
            }
            let owner = narrow(dword(header, 0)?)?;
            return Ok([self.fields, self.methods].map(|tbl| {
                tbl.as_chunks::<8>()
                    .0
                    .partition_point(|row| u16::from_le_bytes([row[0], row[1]]) < owner)
                    as u32
            }));
        }
    }
    fn build_heads(&mut self) {
        self.index.fill(0);
        for (shift, table) in [(0, self.fields), (16, self.methods)] {
            let mut prev = None;
            for (i, row) in table.as_chunks::<8>().0.iter().enumerate() {
                let id = u16::from_le_bytes([row[0], row[1]]);
                if prev != Some(id) {
                    self.index[id as usize] |= (i as u32) << shift;
                    prev = Some(id);
                }
            }
        }
    }
    pub(super) fn base(&self, lane: usize, ty: u16) -> u16 {
        (self.index[ty as usize] >> if lane == MREF { 16 } else { 0 }) as u16
    }
    pub(super) fn owner(&self, lane: usize, id: u16) -> Option<u16> {
        let table = if lane == FREF {
            self.fields
        } else {
            self.methods
        };
        word(table, id as usize * 8).ok()
    }
    fn prototype(&self, method: u16) -> Result<usize> {
        Ok(word(self.methods, method as usize * 8 + 2)? as usize * 12)
    }
    // The predicted type is only a hint. No assumption about execution,
    // inheritance or register liveness is required to invert the filter.
    pub(super) fn state(&self, code: usize, regs: u16, ins: u16) -> Result<State> {
        let record = *self
            .owners
            .get(code)
            .ok_or_else(|| invalid("bad code association"))?;
        let mut state = State {
            ty: [UNKNOWN; 256],
            ret: UNKNOWN,
        };
        if record == 0 || regs > 256 || ins > regs {
            return Ok(state);
        }
        let method = (record - 1) as u16;
        let mut reg = (regs - ins) as usize;
        if (record - 1) & STATIC == 0 && reg < regs as usize {
            state.ty[reg] = word(self.methods, method as usize * 8)?;
            reg += 1;
        }
        let proto = self.prototype(method)?;
        let params = dword(self.protos, proto + 8)? as usize;
        if params != 0 {
            let n = dword(self.front, params)? as usize;
            for i in 0..n.min(regs as usize - reg) {
                state.ty[reg + i] = word(self.front, params + 4 + 2 * i)?;
            }
        }
        Ok(state)
    }
}

pub(super) struct State {
    ty: [u16; 256],
    ret: u16,
}
impl State {
    pub(super) fn receiver(&self, h: u16, tail: &[u8]) -> Result<Option<u16>> {
        let reg = match h as u8 {
            0x52..=0x5f => (h >> 12) as usize,
            0x6e..=0x70 | 0x72 => (word(tail, 0)? & 15) as usize,
            0x74..=0x76 | 0x78 => (word(tail, 0)? & 255) as usize,
            _ => return Ok(None),
        };
        Ok(Some(self.ty[reg]))
    }
    pub(super) fn update(&mut self, ctx: &Context<'_>, h: u16, first: u16) {
        let hi = (h >> 8) as usize;
        match h as u8 {
            0x07 => self.ty[hi & 15] = self.ty[hi >> 4],
            0x08 => self.ty[hi] = self.ty[first as usize & 255],
            0x0c => self.ty[hi] = self.ret,
            0x1f | 0x22 => self.ty[hi] = first,
            0x54 | 0x62 => {
                let dest = if h as u8 == 0x54 { hi & 15 } else { hi };
                self.ty[dest] = word(ctx.fields, first as usize * 8 + 2).unwrap_or(UNKNOWN);
            }
            0x6e..=0x72 | 0x74..=0x78 => {
                self.ret = ctx
                    .prototype(first)
                    .and_then(|a| word(ctx.protos, a + 4))
                    .unwrap_or(UNKNOWN);
            }
            _ => {}
        }
    }
}

pub(super) fn encode(
    data: &[u8],
    code: &Section,
    members: &Section,
    split: bool,
) -> Result<Vec<u8>> {
    let count = code.ends.len() - 1;
    let mut ctx = Context::new(&data[..code.range.start], count)?;
    for (slot, &off) in ctx.index.iter_mut().zip(&code.ends) {
        *slot = off as u32;
    }
    let mut cols: [Vec<u8>; 13] = std::array::from_fn(|_| Vec::new());
    let mut prev = 0u16;
    for pair in members.ends.windows(2) {
        let bases = ctx.member_bases(pair[0])?;
        let mut c = Cursor(&data[pair[0]..pair[1]]);
        let counts = [c.var()?, c.var()?, c.var()?, c.var()?];
        for (k, n) in counts.into_iter().enumerate() {
            var(&mut cols[k], n);
            let mut id = 0u32;
            for j in 0..n {
                let diff = c.var()?;
                let flags = c.var()?;
                let base = if j == 0 { bases[k / 2] } else { 0 };
                var(&mut cols[4 + k], diff.wrapping_sub(base));
                var(&mut cols[8 + k], flags);
                if k < 2 {
                    continue;
                }
                id = id
                    .checked_add(diff)
                    .ok_or_else(|| invalid("method id overflow"))?;
                let off = c.var()?;
                if (off == 0) != (flags & 0x500 != 0) {
                    return Err(invalid("unexpected DEX code offset"));
                }
                if off != 0 {
                    let slot = ctx.index[..count]
                        .binary_search(&off)
                        .map_err(|_| invalid("missing code item"))?;
                    let record = u32::from(narrow(id)?) | ((flags & 8) << 13);
                    ctx.owners[slot] = record + 1;
                    cols[12].extend((slot as u16).wrapping_sub(prev).to_le_bytes());
                    prev = slot as u16;
                }
            }
        }
    }
    ctx.build_heads();
    let encoded = encode_code(data, &code.ends, Some(&ctx), split)?;
    let mut out = Vec::new();
    var(&mut out, count as u32);
    var(&mut out, code.range.len() as u32);
    crate::structured::put_lanes(
        &mut out,
        &[
            &data[code.range.end..members.range.start],
            &join(&cols),
            &encoded,
        ],
    );
    Ok(out)
}

// Code item lengths depend only on header columns, not on the operands.
// Resolve the apparent cycle with class_data before decoding any opcodes.
fn offsets(ctx: &mut Context<'_>, code: &[u8], total: usize) -> Result<()> {
    let mut cols = columns::<N>(code)?;
    let mut pos = 0usize;
    for slot in &mut ctx.index[..ctx.owners.len()] {
        *slot = (ctx.front.len() + pos) as u32;
        let units = cols[5].var()? as usize;
        let tries = narrow(cols[3].var()?)? as usize;
        let tail = cols[7].var()? as usize;
        if units > total / 2 || tail > total {
            return Err(invalid("oversized code item"));
        }
        pos += 16 + 2 * units + tail;
        if tries != 0 {
            pos += 8 * tries + 2 * (units & 1);
        }
        if pos > total {
            return Err(invalid("code table overflow"));
        }
    }
    if total != pos {
        return Err(invalid("DEX code length mismatch"));
    }
    finish(&[cols[3], cols[5], cols[7]])
}

pub(super) fn restore(front: &[u8], src: &[u8], dst: &mut [u8], split: bool) -> Result<()> {
    let mut c = Cursor(src);
    let count = c.var()? as usize;
    let len = c.var()? as usize;
    let [gap, items, body] = crate::structured::lanes(&mut c)?;
    finish(&[c])?;
    if len > dst.len() || gap.0.len() > dst.len() - len || count > len / 16 {
        return Err(invalid("bad linked DEX size"));
    }
    let mut ctx = Context::new(front, count)?;
    offsets(&mut ctx, body.0, len)?;
    let (code, tail) = dst.split_at_mut(len);
    let (pad, members) = tail.split_at_mut(gap.0.len());
    pad.copy_from_slice(gap.0);
    let mut cols = columns::<13>(items.0)?;
    let mut out = Sink {
        data: members,
        pos: 0,
    };
    let mut prev = 0u16;
    while !cols[0].0.is_empty() {
        let base = ctx.member_bases(front.len() + len + pad.len() + out.pos)?;
        let counts = [
            cols[0].var()?,
            cols[1].var()?,
            cols[2].var()?,
            cols[3].var()?,
        ];
        for n in counts {
            out.leb(n)?;
        }
        for (k, n) in counts.into_iter().enumerate() {
            let mut id = 0u32;
            for j in 0..n {
                let delta = cols[4 + k]
                    .var()?
                    .wrapping_add(if j == 0 { base[k / 2] } else { 0 });
                let flags = cols[8 + k].var()?;
                out.leb(delta)?;
                out.leb(flags)?;
                if k < 2 {
                    continue;
                }
                id = id
                    .checked_add(delta)
                    .ok_or_else(|| invalid("method id overflow"))?;
                if flags & 0x500 != 0 {
                    out.leb(0)?;
                } else {
                    prev = prev.wrapping_add(read16(&mut cols[12])?);
                    let slot = prev as usize;
                    if slot >= count {
                        return Err(invalid("code index out of range"));
                    }
                    let record = u32::from(narrow(id)?) | ((flags & 8) << 13);
                    ctx.owners[slot] = record + 1;
                    out.leb(ctx.index[slot])?;
                }
            }
        }
    }
    finish(&cols)?;
    out.finish()?;
    ctx.build_heads();
    restore_code(body.0, code, Some(&ctx), split)
}

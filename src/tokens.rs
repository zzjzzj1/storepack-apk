//! Reversible representations of the already chosen DEFLATE matches.
use crate::bytes::{invalid, var, Cursor, Result};

pub(crate) struct Sequences<'a> {
    tags: Cursor<'a>,
    lengths: Cursor<'a>,
    long_runs: Cursor<'a>,
    variants: Cursor<'a>,
    bits: u8,
}
impl<'a> Sequences<'a> {
    pub fn new(runs: &'a [u8], lengths: &'a [u8], mode: u8) -> Result<Self> {
        let mut r = Cursor(lengths);
        let (bits, long_runs, lengths, variants) = match mode {
            0 => (0, &[][..], lengths, &[][..]),
            1 | 2 => {
                let nr = r.u32()? as usize;
                let nl = r.u32()? as usize;
                (mode + 3, r.take(nr)?, r.take(nl)?, r.0)
            }
            _ => return Err(invalid("unknown sequence encoding")),
        };
        Ok(Self {
            tags: Cursor(runs),
            lengths: Cursor(lengths),
            long_runs: Cursor(long_runs),
            variants: Cursor(variants),
            bits,
        })
    }
    #[inline]
    pub fn next(&mut self) -> Result<(u32, u8, u8)> {
        if self.bits == 0 {
            let run = self.tags.var()?;
            let len = self.lengths.byte()?;
            let alt = if len == 255 { self.lengths.byte()? } else { 0 };
            return Ok((run, len, alt));
        }
        let tag = self.tags.byte()?;
        let mask = (1u8 << self.bits) - 1;
        let mut run = u32::from(tag >> self.bits);
        if run == u32::from(255u8 >> self.bits) {
            run = run
                .checked_add(self.long_runs.var()?)
                .ok_or_else(|| invalid("literal count overflow"))?;
        }
        let mut len = tag & mask;
        if len == mask {
            len = len
                .checked_add(self.lengths.byte()?)
                .ok_or_else(|| invalid("match length overflow"))?;
        }
        let alt = if len == 255 { self.variants.byte()? } else { 0 };
        Ok((run, len, alt))
    }
    pub fn legacy_tail(&mut self) -> Result<u32> {
        self.tags.var()
    }
    pub fn empty(&self) -> bool {
        self.tags.0.is_empty()
            && self.lengths.0.is_empty()
            && self.long_runs.0.is_empty()
            && self.variants.0.is_empty()
    }
}

pub(crate) fn pack_sequences(runs: &[u8], lengths: &[u8], bits: u8) -> Result<(Vec<u8>, Vec<u8>)> {
    let (mut runs, mut lengths) = (Cursor(runs), Cursor(lengths));
    let (mut tags, mut extra_runs, mut extra_lengths, mut variants) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let max_len = (1u8 << bits) - 1;
    let max_run = u32::from(255u8 >> bits);
    while !lengths.0.is_empty() {
        let r = runs.var()?;
        let l = lengths.byte()?;
        tags.push(((r.min(max_run) as u8) << bits) | l.min(max_len));
        if r >= max_run {
            var(&mut extra_runs, r - max_run);
        }
        if l >= max_len {
            extra_lengths.push(l - max_len);
        }
        if l == 255 {
            variants.push(lengths.byte()?);
        }
    }
    if !runs.0.is_empty() {
        return Err(invalid("unpaired literal runs"));
    }
    let mut side = Vec::with_capacity(8 + extra_runs.len() + extra_lengths.len() + variants.len());
    side.extend_from_slice(&(extra_runs.len() as u32).to_le_bytes());
    side.extend_from_slice(&(extra_lengths.len() as u32).to_le_bytes());
    side.extend(extra_runs);
    side.extend(extra_lengths);
    side.extend(variants);
    Ok((tags, side))
}

pub(crate) struct Distances<'a> {
    tags: Cursor<'a>,
    low: Cursor<'a>,
    table: &'a [u8],
    split: bool,
}
impl<'a> Distances<'a> {
    pub fn new(data: &'a [u8], mode: u8) -> Result<Self> {
        if mode == 0 {
            return Ok(Self {
                tags: Cursor(data),
                low: Cursor(&[]),
                table: &[],
                split: false,
            });
        }
        if mode > 2 {
            return Err(invalid("unknown distance encoding"));
        }
        let mut r = Cursor(data);
        let n = r.u32()? as usize;
        let table = if mode == 2 { r.take(256)? } else { &[] };
        let tags = r.take(n)?;
        Ok(Self {
            tags: Cursor(tags),
            low: Cursor(r.0),
            table,
            split: true,
        })
    }
    #[inline]
    pub fn next(&mut self) -> Result<u32> {
        if !self.split {
            return self.tags.var();
        }
        let tag = self.tags.byte()?;
        if tag >= 128 {
            return Ok((u32::from(tag - 128) << 8) | u32::from(self.low.byte()?));
        }
        if self.table.is_empty() {
            return Ok(u32::from(tag));
        }
        let i = 2 * usize::from(tag);
        Ok(u32::from(u16::from_le_bytes([
            self.table[i],
            self.table[i + 1],
        ])))
    }
    pub fn empty(&self) -> bool {
        self.tags.0.is_empty() && self.low.0.is_empty()
    }
}

pub(crate) fn pack_distances(data: &[u8]) -> Result<[Vec<u8>; 2]> {
    let mut r = Cursor(data);
    let mut distances = Vec::new();
    let mut counts = vec![0u32; 32768];
    while !r.0.is_empty() {
        let d = r.var()?;
        if d >= 32768 {
            return Err(invalid("distance exceeds DEFLATE window"));
        }
        distances.push(d as u16);
        counts[d as usize] += 1;
    }
    let mut frequent: Vec<u16> = (0..32768).collect();
    frequent.select_nth_unstable_by_key(128, |&d| (std::cmp::Reverse(counts[usize::from(d)]), d));
    frequent.truncate(128);
    frequent.sort_unstable();
    let mut lookup = vec![255u8; 32768];
    for (i, &d) in frequent.iter().enumerate() {
        lookup[usize::from(d)] = i as u8;
    }
    Ok(std::array::from_fn(|mode| {
        let mut buf = Vec::with_capacity(data.len() + 260);
        buf.extend_from_slice(&(distances.len() as u32).to_le_bytes());
        if mode == 1 {
            for &d in &frequent {
                buf.extend_from_slice(&d.to_le_bytes());
            }
        }
        let mut lows = Vec::new();
        for &d in &distances {
            let code = if mode == 0 {
                d.min(128) as u8
            } else {
                lookup[d as usize]
            };
            if code < 128 {
                buf.push(code);
            } else {
                buf.push(128 + (d >> 8) as u8);
                lows.push(d as u8);
            }
        }
        buf.extend(lows);
        buf
    }))
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Filters {
    pub sequences: u8,
    pub distances: u8,
    pub literal_bits: u8,
}
impl Filters {
    pub fn mode(self) -> u8 {
        1 + self.distances + 4 * self.sequences + 16 * self.literal_bits
    }
    pub fn parse(mode: u8) -> Result<Self> {
        let n = mode
            .checked_sub(1)
            .ok_or_else(|| invalid("missing column mode"))?;
        let f = Self {
            sequences: (n >> 2) & 3,
            distances: n & 3,
            literal_bits: n >> 4,
        };
        if f.sequences > 2 || f.distances > 2 || f.literal_bits > 3 {
            return Err(invalid("unknown column encoding"));
        }
        Ok(f)
    }
}

/// Literals are optionally grouped by their offset in the original LZ output.
/// Positions advance from known match lengths without expanding a match.
pub(crate) struct Literals<'a> {
    flat: Cursor<'a>,
    lanes: [Cursor<'a>; 8],
    pub mask: usize,
}
impl<'a> Literals<'a> {
    pub fn new(data: &'a [u8], bits: u8) -> Result<Self> {
        let mut r = Cursor(data);
        let mut lanes = [Cursor(&[][..]); 8];
        let mut sizes = [0; 8];
        let count = 1usize << bits;
        if bits != 0 {
            for n in &mut sizes[..count] {
                *n = r.u32()? as usize;
            }
            for (lane, n) in lanes.iter_mut().zip(&sizes[..count]) {
                *lane = Cursor(r.take(*n)?);
            }
        }
        Ok(Self {
            flat: r,
            lanes,
            mask: count - 1,
        })
    }
    pub fn contiguous(&mut self, n: usize) -> Result<&'a [u8]> {
        self.flat.take(n)
    }
    #[inline]
    pub fn byte_at(&mut self, pos: usize) -> Result<u8> {
        self.lanes[pos & self.mask].byte()
    }
    pub fn empty(&self) -> bool {
        self.flat.0.is_empty() && self.lanes.iter().all(|r| r.0.is_empty())
    }
}
pub(crate) fn pack_literals(bytes: &[u8], positions: &[u8], bits: u8) -> Vec<u8> {
    debug_assert_eq!(bytes.len(), positions.len());
    let count = 1usize << bits;
    let mut lanes: [Vec<u8>; 9] = Default::default();
    for (&byte, &position) in bytes.iter().zip(positions) {
        let lane = if position == 8 {
            count
        } else {
            usize::from(position) & (count - 1)
        };
        lanes[lane].push(byte);
    }
    let mut out = Vec::with_capacity(count * 4 + bytes.len());
    for lane in &lanes[..count] {
        out.extend_from_slice(&(lane.len() as u32).to_le_bytes());
    }
    for lane in lanes.into_iter().take(count + 1) {
        out.extend(lane);
    }
    out
}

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
        let mut len = tag & mask;
        let long_run = run == u32::from(255u8 >> self.bits);
        if !long_run && len < mask {
            return Ok((run, len, 0));
        }
        if long_run {
            run = run
                .checked_add(self.long_runs.var()?)
                .ok_or_else(|| invalid("literal count overflow"))?;
        }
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
    base: [u16; 256],
    split: bool,
}
impl<'a> Distances<'a> {
    pub fn new(data: &'a [u8], mode: u8) -> Result<Self> {
        if mode == 0 {
            return Ok(Self {
                tags: Cursor(data),
                low: Cursor(&[]),
                base: [0; 256],
                split: false,
            });
        }
        if mode > 2 {
            return Err(invalid("unknown distance encoding"));
        }
        let mut r = Cursor(data);
        let n = r.u32()? as usize;
        // Direct tags supply the entire distance minus one. Escape tags supply
        // its upper seven bits, with the low byte in a separate column.
        let mut base = [0u16; 256];
        for i in 0..128 {
            base[i] = i as u16;
            base[128 + i] = (i as u16) << 8;
        }
        if mode == 2 {
            let (table, _) = r.take(256)?.as_chunks::<2>();
            for (slot, &bytes) in base[..128].iter_mut().zip(table) {
                *slot = u16::from_le_bytes(bytes);
            }
        }
        let tags = r.take(n)?;
        Ok(Self {
            tags: Cursor(tags),
            low: Cursor(r.0),
            base,
            split: true,
        })
    }
    #[inline]
    fn combine(&self, tag: u8, low: u8) -> u32 {
        let mask = 0u8.wrapping_sub(tag >> 7);
        u32::from(self.base[usize::from(tag)]) | u32::from(low & mask)
    }

    #[inline]
    pub fn next(&mut self) -> Result<u32> {
        if !self.split {
            return self.tags.var();
        }
        let tag = self.tags.byte()?;
        let low = self.low.0.first().copied().unwrap_or(0);
        self.low.take(usize::from(tag >> 7))?;
        Ok(self.combine(tag, low))
    }

    #[inline]
    pub fn next_eight(&mut self) -> Result<[u32; 8]> {
        if !self.split {
            let mut distances = [0; 8];
            for d in &mut distances {
                *d = self.tags.var()?;
            }
            return Ok(distances);
        }
        let tags: [u8; 8] = self.tags.take(8)?.try_into().unwrap();
        // Each byte of the product counts escapes up to and including that
        // tag. The count is at most eight, so carries never cross byte lanes.
        const ONES: u64 = 0x0101_0101_0101_0101;
        let flags = (u64::from_le_bytes(tags) >> 7) & ONES;
        if flags == 0 {
            return Ok(tags.map(|tag| u32::from(self.base[usize::from(tag)])));
        }
        let prefix = flags.wrapping_mul(ONES);
        // Shift the inclusive counts by one lane to get zero-based offsets.
        // Direct tags ignore the speculative low byte selected for them.
        let offsets = (prefix << 8).to_le_bytes();
        let available = self.low.0;
        let consumed = self.low.take((prefix >> 56) as usize)?;
        let lows = if let Some(bytes) = available.first_chunk::<8>() {
            u64::from_le_bytes(*bytes)
        } else {
            // Near the end of the column only the checked bytes are readable.
            let mut tail = [0; 8];
            tail[..consumed.len()].copy_from_slice(consumed);
            u64::from_le_bytes(tail)
        };
        Ok(std::array::from_fn(|i| {
            let low = (lows >> (8 * offsets[i])) as u8;
            self.combine(tags[i], low)
        }))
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
        if self.mask == 0 {
            self.flat.byte()
        } else {
            self.lanes[pos & self.mask].byte()
        }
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

#[cfg(test)]
mod tests {
    use super::Distances;

    #[test]
    fn eight_tags_consume_exactly_their_low_bytes() {
        for mode in [1, 2] {
            for mask in 0..=255u8 {
                let mut data = 16u32.to_le_bytes().to_vec();
                if mode == 2 {
                    for i in 0..128u16 {
                        data.extend_from_slice(&(3000 + i).to_le_bytes());
                    }
                }
                // The last group has seven low bytes and a final direct tag.
                // This also exercises the short tail after a variable advance.
                let escapes = 0x7f00u16 | u16::from(mask);
                let mut low = Vec::new();
                let mut expected = [0u32; 16];
                for (i, value) in expected.iter_mut().enumerate() {
                    let tag = (i * 7) as u8;
                    if escapes & (1 << i) != 0 {
                        let byte = 200 + i as u8;
                        data.push(128 + tag);
                        low.push(byte);
                        *value = (u32::from(tag) << 8) | u32::from(byte);
                    } else {
                        data.push(tag);
                        *value = u32::from(tag) + if mode == 2 { 3000 } else { 0 };
                    }
                }
                data.extend(low);
                let mut reader = Distances::new(&data, mode).unwrap();
                assert_eq!(reader.next_eight().unwrap(), expected[..8]);
                assert_eq!(reader.next_eight().unwrap(), expected[8..]);
                assert!(reader.empty());

                data.pop();
                let mut short = Distances::new(&data, mode).unwrap();
                assert_eq!(short.next_eight().unwrap(), expected[..8]);
                assert!(short.next_eight().is_err());
            }
        }
    }
}

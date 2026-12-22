//! A per-piece empirical rANS model. Each active row carries its symbol
//! mask and all but the last normalized frequency. Empty rows consume no bytes.
use super::*;

const ROWS: usize = 256;
const SYMS: usize = 16;
const BITS: usize = 12;
const TOTAL: usize = 1 << BITS;
const BUCKET: u16 = (TOTAL / SYMS) as u16;
const MASK: u32 = TOTAL as u32 - 1;
const FLOOR: u64 = 1 << 32;
pub(super) const BYTES: usize = ROWS * SYMS * size_of::<u64>();

// Alias rANS. Partition 4096 slots into 16 buckets of width 256. Put
// the remaining mass of a light symbol at the bottom of its bucket and
// take the rest from the upper end of a heavy symbol. The donor loses
// exactly the deficit: sum(sizes) stays fixed and at least one more
// bucket becomes final. Ties are always resolved in symbol order.
//
// One u64 holds both possible answers. Each half stores frequency in
// bits 16.., symbol in bits 12..16 and a 12-bit cutoff (primary) or
// rank adjustment (donor). The primary's rank adjustment is always zero.
fn scatter(freq: [u16; SYMS]) -> [u64; SYMS] {
    debug_assert_eq!(freq.iter().sum::<u16>() as usize, TOTAL);
    let mut sizes = freq;
    let mut cells = [0; SYMS];
    let pack =
        |s: usize, low: u16| (u64::from(freq[s]) << 16) | ((s as u64) << BITS) | u64::from(low);
    while let Some(i) = sizes.iter().position(|&v| v < BUCKET) {
        // The sum invariant guarantees a donor for every light bucket.
        let j = sizes.iter().position(|&v| v > BUCKET).unwrap();
        cells[i] = pack(i, sizes[i]) | (pack(j, sizes[j] - BUCKET) << 32);
        sizes[j] -= BUCKET - sizes[i];
        sizes[i] = BUCKET;
    }
    for (i, cell) in cells.iter_mut().enumerate() {
        if *cell == 0 {
            *cell = pack(i, BUCKET);
        }
    }
    cells
}

#[inline(always)]
fn parts(cell: u64, x: u32) -> u32 {
    if x < (cell as u32 & MASK) {
        cell as u32 & !MASK
    } else {
        (cell >> 32) as u32
    }
}

fn normalize(hist: &[u32; SYMS]) -> [u16; SYMS] {
    let sum = u64::from(hist.iter().sum::<u32>());
    let mut freq = [0u16; SYMS];
    let mut rem = [0i64; SYMS];
    let mut used = 0;
    for (i, &count) in hist.iter().enumerate() {
        if count != 0 {
            let weight = u64::from(count) * TOTAL as u64;
            let f = (weight / sum).max(1);
            freq[i] = f as u16;
            rem[i] = weight as i64 - (f * sum) as i64;
            used += f;
        }
    }
    while used < TOTAL as u64 {
        let i = (0..SYMS)
            .filter(|&i| freq[i] > 0)
            .max_by_key(|&i| rem[i])
            .unwrap();
        freq[i] += 1;
        rem[i] -= sum as i64;
        used += 1;
    }
    while used > TOTAL as u64 {
        let i = (0..SYMS)
            .filter(|&i| freq[i] > 1)
            .min_by_key(|&i| rem[i])
            .unwrap();
        freq[i] -= 1;
        rem[i] += sum as i64;
        used -= 1;
    }
    freq
}

#[derive(Default)]
pub(super) struct Events(Vec<(u8, u8)>);

impl Events {
    pub(super) fn emit(&mut self, row: usize, symbol: usize) {
        debug_assert!(row < ROWS && symbol < SYMS);
        self.0.push((row as u8, symbol as u8));
    }

    pub(super) fn finish(self) -> (Vec<u8>, Vec<u8>) {
        let mut hist = [[0u32; SYMS]; ROWS];
        for &(r, s) in &self.0 {
            hist[r as usize][s as usize] += 1;
        }
        let mut counts = Vec::new();
        // The server alone needs the inverse map. Only materialize active rows.
        let mut map = Vec::<u16>::new();
        let mut intervals = [[(0u32, 0u16); SYMS]; ROWS];
        for (r, row) in hist.iter().enumerate() {
            let mut mask = 0u16;
            for (s, &n) in row.iter().enumerate() {
                if n != 0 {
                    mask |= 1 << s;
                }
            }
            if mask == 0 {
                continue;
            }
            counts.push(r as u8);
            counts.extend(mask.to_le_bytes());

            let base = map.len();
            let mut start = 0u16;
            let freq = normalize(row);
            for (s, f) in freq.into_iter().enumerate() {
                if f == 0 {
                    continue;
                }
                intervals[r][s] = ((base + start as usize) as u32, f);
                start += f;
                if start < TOTAL as u16 {
                    var(&mut counts, u32::from(f));
                }
            }
            map.resize(base + TOTAL, 0);
            for (i, cell) in scatter(freq).into_iter().enumerate() {
                let split = (cell as u32 & MASK) as u16;
                for (lo, hi) in [(0, split), (split, BUCKET)] {
                    if lo == hi {
                        continue;
                    }
                    let v = parts(cell, lo as u32);
                    let symbol = (v as usize >> BITS) & 15;
                    let begin = intervals[r][symbol].0 as usize + (v & MASK) as usize + lo as usize;
                    let dst = &mut map[begin..begin + usize::from(hi - lo)];
                    let slot = i as u16 * BUCKET + lo;
                    for (k, x) in dst.iter_mut().enumerate() {
                        *x = slot + k as u16;
                    }
                }
            }
        }
        let mut state = FLOOR;
        let mut words = Vec::<u32>::new();
        for &(r, s) in self.0.iter().rev() {
            let (lo, f) = intervals[r as usize][s as usize];
            let f = u64::from(f);
            // Test before dividing to allow the full frequency f=4096.
            if state >> (64 - BITS) >= f {
                words.push(state as u32);
                state >>= 32;
            }
            state = (state / f) * TOTAL as u64 + u64::from(map[lo as usize + (state % f) as usize]);
        }
        let mut stream = Vec::with_capacity(8 + 4 * words.len());
        stream.extend(state.to_le_bytes());
        for w in words.into_iter().rev() {
            stream.extend(w.to_le_bytes());
        }
        (counts, stream)
    }
}

pub(super) struct Decoder<'a> {
    table: Vec<u64>,
    state: u64,
    words: Cursor<'a>,
}

impl<'a> Decoder<'a> {
    pub(super) fn open(mut counts: Cursor<'_>, mut words: Cursor<'a>) -> Result<Self> {
        let state = u64::from_le_bytes(words.take(8)?.try_into().unwrap());
        if state < FLOOR || !words.0.len().is_multiple_of(4) {
            return Err(invalid("invalid entropy state"));
        }
        let mut table = Vec::new();
        table
            .try_reserve_exact(ROWS * SYMS)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        table.resize(ROWS * SYMS, 0);
        let mut prev = None;
        while !counts.0.is_empty() {
            let row = counts.byte()? as usize;
            let mut mask = u16::from_le_bytes(counts.take(2)?.try_into().unwrap());
            if prev.is_some_and(|old| row <= old) || mask == 0 {
                return Err(invalid("invalid probability row"));
            }
            prev = Some(row);
            let mut left = TOTAL;
            let mut freq = [0; SYMS];
            while mask != 0 {
                let s = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let f = if mask == 0 {
                    left
                } else {
                    counts.var()? as usize
                };
                if f == 0 || f > left - mask.count_ones() as usize {
                    return Err(invalid("invalid probability weight"));
                }
                freq[s] = f as u16;
                left -= f;
            }
            table[row * SYMS..(row + 1) * SYMS].copy_from_slice(&scatter(freq));
        }
        Ok(Self {
            table,
            state,
            words,
        })
    }

    #[inline(always)]
    pub(super) fn read(&mut self, row: usize) -> Result<usize> {
        let k = (self.state & 255) as u32;
        let idx = (self.state as usize >> 8) & (SYMS - 1);
        let cell = self.table[row * SYMS + idx];
        let v = parts(cell, k);
        if v == 0 {
            return Err(invalid("missing probability row"));
        }
        self.state = (self.state >> BITS) * u64::from(v >> 16) + u64::from((v & MASK) + k);
        if self.state < FLOOR {
            self.state = (self.state << 32) | u64::from(self.words.u32()?);
        }
        Ok(((v >> BITS) & 15) as usize)
    }

    pub(super) fn finish(self) -> Result<()> {
        if self.state != FLOOR {
            return Err(invalid("wrong terminal entropy state"));
        }
        finish(&[self.words])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn assert_partition(freq: [u16; SYMS]) {
        let cells = scatter(freq);
        let mut seen = [false; TOTAL];
        let mut base = [0; SYMS];
        for i in 1..SYMS {
            base[i] = base[i - 1] + freq[i - 1] as usize;
        }
        for slot in 0..TOTAL {
            let x = (slot & 255) as u32;
            let desc = parts(cells[slot >> 8], x);
            let s = ((desc >> BITS) & 15) as usize;
            let rank = (desc & MASK) + x;
            assert_eq!(desc >> 16, u32::from(freq[s]));
            assert!(rank < u32::from(freq[s]));
            assert!(!std::mem::replace(&mut seen[base[s] + rank as usize], true));
        }
        assert!(seen.iter().all(|&x| x));
    }
    #[test]
    fn all_two_symbol_splits_are_bijections() {
        for a in 0..=TOTAL {
            let mut freq = [0; SYMS];
            freq[2] = a as u16;
            freq[15] = (TOTAL - a) as u16;
            assert_partition(freq);
        }
    }

    #[test]
    fn skewed_rows_keep_all_rare_symbols_and_the_exact_total() {
        for first in 0..SYMS {
            for count in 1..=SYMS {
                let mut hist = [0u32; SYMS];
                for i in 0..count {
                    hist[(i + first) % SYMS] = 1;
                }
                hist[first] = 12 << 20;
                let freq = normalize(&hist);
                assert_partition(freq);
                assert_eq!(freq.iter().sum::<u16>() as usize, TOTAL);
                for i in 0..SYMS {
                    assert_eq!(freq[i] != 0, hist[i] != 0);
                }
            }
        }
    }

    #[test]
    fn interleaved_contexts_decode_in_original_order() {
        let mut e = Events::default();
        let mut x = 937u32;
        for i in 0..32768 {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let row = i % ROWS;
            let sym = if row == 0 {
                7
            } else if row.is_multiple_of(2) && i > 256 {
                0
            } else {
                (x >> 28) as usize
            };
            e.emit(row, sym);
        }
        let original = e.0.clone();
        let (counts, stream) = e.finish();
        assert!(stream.len() > 8);
        let mut d = Decoder::open(Cursor(&counts), Cursor(&stream)).unwrap();
        for (r, v) in original {
            assert_eq!(d.read(r as usize).unwrap(), v as usize);
        }
        d.finish().unwrap();
        let mut e = Events::default();
        for _ in 0..1000 {
            e.emit(63, 15);
        }
        let (counts, stream) = e.finish();
        assert_eq!(counts, [63, 0, 128]);
        assert_eq!(stream, FLOOR.to_le_bytes());
    }

    #[test]
    fn invalid_weights_rows_and_stream_tails_fail() {
        let init = FLOOR.to_le_bytes();
        for c in [
            &[255, 1, 0, 255, 1, 0][..],
            &[0, 0, 0],
            &[0, 3, 0],
            &[0, 3, 0, 0],
            &[0, 7, 0, 255, 31],
            &[0, 3, 0, 128, 32],
            &[0, 3, 0, 255, 255, 255, 255, 15],
            &[0, 1, 0, 0, 1, 0],
            &[4, 1, 0, 2, 1, 0],
        ] {
            assert!(Decoder::open(Cursor(c), Cursor(&init)).is_err());
        }
        for w in [&init[..7], &[0; 8], &[255; 9]] {
            assert!(Decoder::open(Cursor(&[]), Cursor(w)).is_err());
        }
        let mut d = Decoder::open(Cursor(&[]), Cursor(&init)).unwrap();
        assert!(d.read(0).is_err());
        let mut d = Decoder::open(Cursor(&[0, 3, 0, 1]), Cursor(&init)).unwrap();
        assert!(d.read(0).is_err());
        let mut stream = init.to_vec();
        stream.extend([0; 4]);
        assert!(Decoder::open(Cursor(&[]), Cursor(&stream))
            .unwrap()
            .finish()
            .is_err());
    }
}

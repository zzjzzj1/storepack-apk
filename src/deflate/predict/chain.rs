//! Bounded, piece-local LZ77 history. Short references use two recent
//! positions. Only four-byte prefixes have a searchable history. All
//! references are checked against the original bytes, including collisions.
use super::*;

const SLOTS: usize = 1 << 16;
const SHORT_SLOTS: usize = 1 << 14;
const STEP: usize = 512;
// A zero stamp means expired. A current position is stored as
// at - base + WINDOW + 1. Rebasing never discards a legal distance.
const EPOCH: usize = 31 * 1024;
const MAX_LEN: usize = 258;
const _: () = assert!(
    EPOCH + WINDOW < SLOTS && WINDOW + STEP <= SLOTS && STEP > MAX_LEN && STEP < SHORT_SLOTS
);
pub(super) const BYTES: usize = (3 * SLOTS + SHORT_SLOTS) * size_of::<u16>();

pub(super) struct Chain<'a> {
    pub(super) src: &'a [u8],
    heads: Box<[u16; 2 * SLOTS]>,
    links: Box<[u16; SLOTS]>,
    near: Box<[u16; SHORT_SLOTS]>,
    built: usize,
    base: usize,
}

fn zeroed<T: Default + Copy, const N: usize>() -> Result<Box<[T; N]>> {
    let mut v = Vec::new();
    v.try_reserve_exact(N)
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    v.resize(N, T::default());
    v.into_boxed_slice()
        .try_into()
        .map_err(|_| invalid("wrong index length"))
}

// The two odd multipliers from MurmurHash3's 32-bit finalizer are
// used independently here. Equal keys always land in the same bucket.
#[inline(always)]
fn short_slot(w: u32) -> usize {
    ((w & 0x00ff_ffff).wrapping_mul(0x85eb_ca6b) >> 16) as usize
}

#[inline(always)]
fn long_slot(w: u32) -> usize {
    (w.wrapping_mul(0xc2b2_ae35) >> 16) as usize
}

impl<'a> Chain<'a> {
    pub(super) fn new(src: &'a [u8]) -> Result<Self> {
        if src.len() > u32::MAX as usize {
            return Err(invalid("prediction piece too long"));
        }
        Ok(Self {
            src,
            heads: zeroed()?,
            links: zeroed()?,
            near: zeroed()?,
            built: 0,
            base: 0,
        })
    }

    #[inline(always)]
    fn insert(&mut self, at: usize, w: u32) {
        let now = (at - self.base + WINDOW + 1) as u16;

        let near = now - std::mem::replace(&mut self.heads[short_slot(w)], now);
        let dist = now - std::mem::replace(&mut self.heads[SLOTS + long_slot(w)], now);
        self.near[at & (SHORT_SLOTS - 1)] = near;
        // Store an absolute low word, so following a link only needs
        // one dependent load. Discard expired distances when queried.
        self.links[at & (SLOTS - 1)] = (at as u16).wrapping_sub(dist);
    }

    // At p, use the head saved immediately before inserting p. The ring
    // retains all links needed by a window even at the beginning of a batch.
    #[inline(never)]
    fn extend_index(&mut self, pos: usize) {
        let end = (pos + STEP).min(self.src.len());
        let stop = end.min(self.src.len().saturating_sub(2));
        while self.built < stop {
            if self.built == self.base + EPOCH {
                for t in self.heads.iter_mut() {
                    *t = t.saturating_sub(EPOCH as u16);
                }
                self.base += EPOCH;
            }
            let last = stop.min(self.base + EPOCH);
            let end4 = last.min(self.src.len() - 3);
            let mut start = self.built;
            // Eight overlapping little-endian words need 11 bytes.
            // Keeping one more byte in reserve permits two 8-byte loads.
            while start + 8 < end4 {
                let x = u64::from_le_bytes(self.src[start..start + 8].try_into().unwrap());
                let y = u64::from_le_bytes(self.src[start + 4..start + 12].try_into().unwrap());
                for i in 0..4 {
                    self.insert(start + i, (x >> (i * 8)) as u32);
                }
                for i in 0..4 {
                    self.insert(start + i + 4, (y >> (i * 8)) as u32);
                }
                start += 8;
            }
            for at in start..end4 {
                self.insert(
                    at,
                    u32::from_le_bytes(self.src[at..at + 4].try_into().unwrap()),
                );
            }
            if end4 < last {
                let old = end4;
                // The last three bytes have no four-byte key.
                let key =
                    u32::from_le_bytes([self.src[old], self.src[old + 1], self.src[old + 2], 0]);
                self.near[old & (SHORT_SLOTS - 1)] =
                    (old - self.base + WINDOW + 1) as u16 - self.heads[short_slot(key)];
            }
            self.built = last;
        }
        self.built = end;
    }
    #[inline(always)]
    pub(super) fn near(&self, at: usize) -> usize {
        if self.src.len() - at < 3 {
            0
        } else {
            let d = self.near[at & (SHORT_SLOTS - 1)] as usize;
            if d <= WINDOW {
                d
            } else {
                0
            }
        }
    }
    // Only follow one additional short reference. The guard covers
    // an entire lookahead batch, so this is independent of refill timing.
    #[inline(always)]
    pub(super) fn other(&self, p: usize) -> usize {
        let a = self.near(p);
        if a == 0 || a > SHORT_SLOTS - STEP {
            return 0;
        }
        let b = self.near(p - a);
        if b == 0 || a + b > WINDOW {
            0
        } else {
            a + b
        }
    }
    // Return a short class (0, 3, or 4+ matching bytes encoded as
    // 0, 1, 2) and an exact 0..=8 byte prefix length for the long head.
    #[inline(always)]
    pub(super) fn hints(&self, at: usize, near: usize, head: usize) -> (usize, usize) {
        let a = &self.src[at..];
        if let Some(x) = a.first_chunk::<8>() {
            let y = u64::from_le_bytes(self.src[at - near..at - near + 8].try_into().unwrap());
            let z = u64::from_le_bytes(self.src[at - head..at - head + 8].try_into().unwrap());
            let obs = u64::from_le_bytes(*x);
            // An absent head refers to this position. Force a mismatch.
            let u = ((obs ^ y) as u32) | (near == 0) as u32;
            let v = (obs ^ z) | ((head == 0) as u64);
            return (
                usize::from(u & 0xffffff == 0) + usize::from(u == 0),
                (v.trailing_zeros() >> 3) as usize,
            );
        }
        let u = self.sample(at, near);
        (
            usize::from(u >= 3) + usize::from(u >= 4),
            self.sample(at, head),
        )
    }
    #[inline(always)]
    pub(super) fn sample(&self, at: usize, d: usize) -> usize {
        if d == 0 {
            0
        } else {
            self.common(at, d, (self.src.len() - at).min(8))
        }
    }

    #[inline(always)]
    fn link(&self, at: usize) -> usize {
        let d = (at as u16).wrapping_sub(self.links[at & (SLOTS - 1)]) as usize;
        if d <= WINDOW {
            d
        } else {
            0
        }
    }

    #[inline(always)]
    pub(super) fn first(&mut self, at: usize) -> usize {
        if at + MAX_LEN >= self.built && self.built < self.src.len() {
            self.extend_index(at);
        }
        if self.src.len() - at < 4 {
            return 0;
        }
        self.link(at)
    }

    #[inline(always)]
    fn step(&self, at: usize, d: usize) -> usize {
        let delta = self.link(at - d);
        if delta == 0 || d + delta > WINDOW {
            0
        } else {
            d + delta
        }
    }

    pub(super) fn index_of(&self, at: usize, mut d: usize, want: usize) -> Option<usize> {
        for rank in 0..=255 {
            if d == 0 || d > want {
                break;
            }
            if d == want {
                return Some(rank);
            }
            d = self.step(at, d);
        }
        None
    }

    #[inline]
    pub(super) fn lookup(&self, at: usize, mut d: usize, rank: usize) -> Result<usize> {
        for _ in 0..rank {
            if d == 0 {
                break;
            }
            d = self.step(at, d);
        }
        if d == 0 {
            Err(invalid("invalid chain position"))
        } else {
            Ok(d)
        }
    }

    #[inline(always)]
    fn common(&self, at: usize, d: usize, cap: usize) -> usize {
        let a = &self.src[at..];
        let b = &self.src[at - d..];
        if let (Some(x), Some(y)) = (a.first_chunk::<8>(), b.first_chunk::<8>()) {
            let cmp = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
            if cmp != 0 {
                return ((cmp.trailing_zeros() / 8) as usize).min(cap);
            }
            if cap <= 8 {
                return cap;
            }
            return Self::slow(a, b, 8, cap);
        }
        Self::slow(a, b, 0, cap)
    }
    #[inline(never)]
    fn slow(a: &[u8], b: &[u8], mut n: usize, cap: usize) -> usize {
        while n + 8 <= cap {
            let x = u64::from_le_bytes(a[n..n + 8].try_into().unwrap());
            let y = u64::from_le_bytes(b[n..n + 8].try_into().unwrap());
            if x != y {
                return n + ((x ^ y).trailing_zeros() / 8) as usize;
            }
            n += 8;
        }
        while n < cap && a[n] == b[n] {
            n += 1;
        }
        n
    }

    #[inline(always)]
    pub(super) fn length(&self, at: usize, d: usize) -> usize {
        self.common(at, d, (self.src.len() - at).min(MAX_LEN))
    }

    // Older candidates win only on a strictly longer match.
    #[inline]
    pub(super) fn best(&self, at: usize, mut d: usize, depth: usize) -> (usize, usize) {
        let cap = (self.src.len() - at).min(MAX_LEN);
        let mut best = 0;
        let mut len = 3;
        if d == 0 {
            return (0, 3);
        }
        let mut idx = (at as u16).wrapping_sub(d as u16);
        for _ in 0..depth {
            let next = self.links[idx as usize];
            if self.src[at + len] == self.src[at + len - d] {
                let n = self.common(at, d, cap);
                if n > len {
                    best = d;
                    len = n;
                    if len == cap {
                        break;
                    }
                    // An improvement must also copy bytes [len-3, len].
                    // If this four-byte key has no previous position, no
                    // longer match exists. Never traverse that other list.
                    if self.link(at + len - 3) == 0 {
                        break;
                    }
                }
            }
            let nd = (at as u16).wrapping_sub(next) as usize;
            // A valid predecessor is strictly farther away. This
            // also rejects a wrapped sum of an expired stamp and d.
            if nd <= d || nd > WINDOW {
                break;
            }
            d = nd;
            idx = next;
        }
        (best, len)
    }

    #[inline(always)]
    pub(super) fn look(&self, q: usize) -> usize {
        if q + 8 > self.src.len() {
            return 0;
        }
        let d = self.link(q);
        let a = u64::from_le_bytes(self.src[q..q + 8].try_into().unwrap());
        let b = u64::from_le_bytes(self.src[q - d..q - d + 8].try_into().unwrap());
        (((a ^ b) | u64::from(d == 0)).trailing_zeros() >> 3) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn common(src: &[u8], a: usize, b: usize) -> usize {
        src[a..]
            .iter()
            .zip(&src[b..])
            .take(MAX_LEN)
            .take_while(|(u, v)| u == v)
            .count()
    }

    // Full position lists are deliberately independent of stamps, ring
    // wraparound, prefix word comparisons and the early termination test.
    #[test]
    fn compares_against_online_lists_across_wrap_and_skipped_regions() {
        let mut src = Vec::new();
        let mut state = 441u32;
        for i in 0..(5 * SLOTS + 41) {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            src.push(match (i / 701) % 5 {
                0 => 0,
                1 => (i % 9) as u8,
                2 if i >= WINDOW => src[i - WINDOW],
                3 => (state >> 29) as u8,
                _ => (state >> 24) as u8,
            });
        }
        let mut index = Chain::new(&src).unwrap();
        let mut long = vec![Vec::<usize>::new(); SLOTS];
        let mut short = vec![Vec::<usize>::new(); SLOTS];
        for (p, w) in src.windows(4).enumerate() {
            let key = u32::from_le_bytes(w.try_into().unwrap());
            let l = &mut long[long_slot(key)];
            let s = &mut short[short_slot(key)];
            if !(3000..71000).contains(&p)
                && (p % 173 == 0 || p % STEP < 3 || p % EPOCH < 3 || src.len() - p < 12)
            {
                let head = index.first(p);
                let recent = |i: usize| s.iter().rev().nth(i).map_or(0, |&a| p - a);
                let a = recent(0);
                let near = if a > WINDOW { 0 } else { a };
                let b = recent(1);
                let other = if a > SHORT_SLOTS - STEP || b > WINDOW {
                    0
                } else {
                    b
                };
                assert_eq!(index.near(p), near);
                assert_eq!(index.other(p), other);
                let mut first = 0;
                let mut total = 0;
                let mut best = (0, 3);
                for (rank, &q) in l.iter().rev().take(128).enumerate() {
                    let d = p - q;
                    if d > WINDOW {
                        break;
                    }
                    if rank == 0 {
                        first = d;
                    }
                    total += 1;
                    let n = common(&src, p, q);
                    if rank < 12 || rank == 127 {
                        assert_eq!(index.lookup(p, head, rank).unwrap(), d);
                        assert_eq!(index.index_of(p, head, d), Some(rank));
                        assert_eq!(index.length(p, d), n);
                    }
                    if n > best.1 {
                        best = (d, n);
                    }
                    if matches!(rank, 0 | 7 | 19 | 63) {
                        assert_eq!(index.best(p, head, rank + 1), best);
                    }
                }
                assert_eq!(head, first);
                if total < 128 {
                    assert!(index.lookup(p, head, total).is_err());
                }
                assert_eq!(index.best(p, head, 128), best, "at {p}");
                let sn = if near == 0 {
                    0
                } else {
                    common(&src, p, p - near)
                };
                let hn = if first == 0 {
                    0
                } else {
                    common(&src, p, p - first).min(8)
                };
                assert_eq!(
                    index.hints(p, near, head),
                    (usize::from(sn >= 3) + usize::from(sn >= 4), hn)
                );
            }
            s.push(p);
            l.push(p);
        }
        let t = src.len() - 3;
        assert_eq!(index.first(t), 0);
        let slot = short_slot(u32::from_le_bytes([src[t], src[t + 1], src[t + 2], 0]));
        assert_eq!(
            index.near(t),
            short[slot]
                .last()
                .map_or(0, |&a| if t - a > WINDOW { 0 } else { t - a })
        );
        for i in t + 1..src.len() {
            assert_eq!(index.first(i), 0);
            assert_eq!(index.near(i), 0);
        }
    }

    #[test]
    fn maximum_distance_and_colliding_keys_use_real_bytes() {
        let mut bytes = vec![0; SLOTS + WINDOW + 8];
        let a = 0x12345678u32;
        let b = (a + 1..).find(|&b| long_slot(a) == long_slot(b)).unwrap();
        let p = SLOTS + WINDOW;
        for (at, word) in [(SLOTS, a), (SLOTS + 200, b), (p, a)] {
            bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        let mut index = Chain::new(&bytes).unwrap();
        let head = index.first(p);
        assert_ne!(head, WINDOW);
        assert_eq!(index.best(p, head, 1).0, 0);
        assert_eq!(index.best(p, head, 128), (WINDOW, 8));
        assert!(index.index_of(p, head, WINDOW).is_some());
        assert!(index.index_of(p, head, WINDOW + 1).is_none());
    }

    #[test]
    fn last_triple_and_short_cache_expiry_are_exact() {
        for gap in [
            STEP - 1,
            STEP,
            SHORT_SLOTS - STEP,
            SHORT_SLOTS - STEP + 1,
            WINDOW,
            WINDOW + 1,
        ] {
            let p = gap + 32;
            let mut bytes = vec![0; p + 3];
            for i in [1, 32, p] {
                bytes[i..i + 3].copy_from_slice(b"xyz");
            }
            let mut h = Chain::new(&bytes).unwrap();
            assert_eq!(h.first(p), 0);
            assert_eq!(h.near(p), if gap <= WINDOW { gap } else { 0 });
            assert_eq!(
                h.other(p),
                if gap <= SHORT_SLOTS - STEP {
                    gap + 31
                } else {
                    0
                }
            );
            assert_eq!(h.first(p + 1), 0);
        }
    }
}

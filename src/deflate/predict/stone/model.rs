//! Immutable rANS model. The inverse table is derived at compile time, so
//! encoder and decoder cannot drift and clients never allocate it per frame.
use super::{Predictor, CHAIN_RING, ESCAPE, NB, NEAR_RING, WINDOW};

include!("tables.rs");

const ROWS: usize = FREQUENCY.len();
const SLOTS: usize = 1 << NB;
const CODES: [[(u16, u16); 16]; ROWS] = {
    let mut codes = [[(0, 0); 16]; ROWS];
    let mut row = 0;
    while row < ROWS {
        let mut i = 0;
        let mut start = 0;
        while i < 16 {
            let freq = FREQUENCY[row][i];
            codes[row][i] = (freq, start);
            start += freq;
            i += 1;
        }
        assert!(start as usize == SLOTS);
        row += 1;
    }
    codes
};
static ENCODE: [[(u16, u16); 16]; ROWS] = CODES;
static DECODE: [[u32; SLOTS]; ROWS] = {
    let mut result = [[0; SLOTS]; ROWS];
    let mut row = 0;
    while row < ROWS {
        let mut sym = 0;
        while sym < 16 {
            let (freq, start) = CODES[row][sym];
            let mut delta = 0;
            while delta < freq {
                // Low nibble: symbol, middle bits: slot - start, high bits: frequency.
                result[row][(start + delta) as usize] =
                    ((freq as u32) << 16) | ((delta as u32) << 4) | sym as u32;
                delta += 1;
            }
            sym += 1;
        }
        row += 1;
    }
    result
};

pub(super) fn encode(key: usize, symbol: u8, extra: &mut Vec<u8>) -> (u64, u64) {
    let codes = &ENCODE[key];
    let (freq, start) = match codes[symbol as usize] {
        (0, _) => {
            extra.push(symbol);
            codes[ESCAPE]
        }
        other => other,
    };
    (u64::from(freq), u64::from(start))
}

#[inline(always)]
pub(super) fn decode(key: usize, slot: usize) -> u32 {
    DECODE[key][slot]
}

#[cold]
fn partial_word(bytes: &[u8]) -> u64 {
    let mut buf = [0; 8];
    buf[..bytes.len()].copy_from_slice(bytes);
    u64::from_le_bytes(buf)
}

#[inline(always)]
fn class(n: usize) -> usize {
    usize::from(n >= 4) + usize::from(n >= 5) + usize::from(n >= 7)
}

// The first lookup uses the nearest 3/4-byte hits and alignment. The
// second adds competing matches up to four bytes ahead. Near the end of a
// piece missing bytes are zero and a missing link has distance pos + 1.
#[inline(always)]
pub(super) fn features(pr: &Predictor<'_>, pos: usize) -> usize {
    if pos + 8 <= pr.src.len() {
        classify::<true>(pr, pos)
    } else {
        classify::<false>(pr, pos)
    }
}

#[inline(always)]
fn classify<const FULL: bool>(pr: &Predictor<'_>, pos: usize) -> usize {
    let word = |at: usize| {
        let src = &pr.src[at..];
        if FULL || src.len() >= 8 {
            u64::from_le_bytes(src[..8].try_into().unwrap())
        } else {
            partial_word(src)
        }
    };
    let link = |n: usize| {
        let p = pos + n;
        if !FULL && p >= pr.src.len() {
            return p + 1;
        }
        pr.index[Predictor::HEADS + NEAR_RING + (p & (CHAIN_RING - 1))] as usize
    };
    let current = word(pos);
    let diff = |d: usize| current ^ word(pos.saturating_sub(d));
    let valid = |d: usize| usize::from(d <= pos.min(WINDOW));
    let probe = |n| {
        let d = link(n);
        (valid(d), diff(d))
    };

    let near = pr.last_three(pos);
    let age = usize::from(near > 16) + usize::from(near > 256) + usize::from(near > 4096);
    let a = diff(near);
    let x3 = usize::from(a & 0xffffff == 0) + usize::from(a as u32 == 0);
    let d4 = link(0);
    let prefix = diff(d4).trailing_zeros() as usize / 8;
    let span = valid(d4) * prefix;
    let bucket = valid(d4) * (1 + prefix.saturating_sub(3));
    let same = usize::from(d4 == link(1));
    let (v1, x1) = probe(1);
    let (v2, x2) = probe(2);
    let (v3, x3word) = probe(3);
    let (v4, x4) = probe(4);
    let n1 = v1 * class((x1 >> 8).trailing_zeros() as usize / 8);
    let n2 = v2 * class((x2 >> 16).trailing_zeros() as usize / 8);
    let n3 = v3 * (usize::from((x3word >> 24) as u32 == 0) + usize::from(x3word >> 24 == 0));
    let n4 = v4 * usize::from(x4 >> 32 == 0);
    let longer = (v1 * usize::from(x1.trailing_zeros() as usize / 8 > span))
        | (v2 * usize::from(x2.trailing_zeros() as usize / 8 > span))
        | (v3 * usize::from(x3word.trailing_zeros() as usize / 8 > span));
    let cutoff = pos.saturating_sub(WINDOW);
    let prev = pr.previous(if valid(d4) != 0 { pos - d4 } else { pos });
    let offset = span.saturating_sub(3);
    let end = if FULL || pos + offset < pr.src.len() {
        pr.previous(pos + offset)
    } else {
        0
    };
    let viable = valid(d4) * usize::from(prev > cutoff) * usize::from(end > cutoff + offset);

    let key = ((((x3 * 4 + age) * 7 + bucket) * 4 + n1) * 2 + same) * 4 + (pos & 3);
    let group = PRIMARY[key] as usize;
    SECONDARY[((((group * 4 + n2) * 3 + n3) * 2 + n4) * 2 + longer) * 2 + viable] as usize
}

//! The server decodes DEFLATE symbols, never copying a byte from the LZ window.
//! The client emits canonical Huffman codes from the original tables.
use crate::bytes::{invalid, var, Bits, Cursor, Result, Writer};
use crate::huffman::{fixed, fixed_lookups, Book, Code, Lookup, Trees};
use crate::tokens::{Distances, Literals, Sequences};
use std::ops::Range;
use std::sync::LazyLock;

#[derive(Clone, Default)]
pub(crate) struct Columns {
    pub headers: Vec<u8>,
    pub runs: Vec<u8>,
    pub lengths: Vec<u8>,
    pub distances: Vec<u8>,
    pub literals: Vec<u8>,
    pub positions: Vec<u8>,
}
impl Columns {
    pub fn sizes(&self) -> [usize; 5] {
        [
            self.headers.len(),
            self.runs.len(),
            self.lengths.len(),
            self.distances.len(),
            self.literals.len(),
        ]
    }
}
pub(crate) struct Readers<'a> {
    pub headers: Cursor<'a>,
    pub sequences: Sequences<'a>,
    pub distances: Distances<'a>,
    pub literals: Literals<'a>,
}

const CL_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];
const LBASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
#[derive(Clone, Copy)]
struct LengthCode {
    symbol: u16,
    extra: u8,
    width: u8,
}

// The last entry is the second representation of length 258 (symbol 284).
const LENGTH_CODES: [LengthCode; 257] = {
    let mut table = [LengthCode {
        symbol: 0,
        extra: 0,
        width: 0,
    }; 257];
    let mut symbol = 0;
    while symbol < 29 {
        let start = (LBASE[symbol] - 3) as usize;
        let end = if symbol == 28 {
            256
        } else {
            (LBASE[symbol + 1] - 3) as usize
        };
        let mut delta = start;
        while delta < end {
            table[delta] = LengthCode {
                symbol: 257 + symbol as u16,
                extra: (delta - start) as u8,
                width: LEXTRA[symbol],
            };
            delta += 1;
        }
        symbol += 1;
    }
    table[256] = LengthCode {
        symbol: 284,
        extra: 31,
        width: 5,
    };
    table
};
const DBASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DEXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

struct Lengths {
    values: [u8; 320],
    used: usize,
    nl: usize,
    nd: usize,
}
impl Lengths {
    fn new(nl: u8, nd: u8) -> Result<Self> {
        if nl > 29 || nd > 31 {
            return Err(invalid("bad dynamic tree sizes"));
        }
        Ok(Self {
            values: [0; 320],
            used: 0,
            nl: 257 + nl as usize,
            nd: 1 + nd as usize,
        })
    }
    fn push(&mut self, token: u8) -> Result<()> {
        let (count, value) = match token {
            0..=15 => (1, token),
            16..=19 if self.used > 0 => (3 + usize::from(token - 16), self.values[self.used - 1]),
            20..=27 => (3 + usize::from(token - 20), 0),
            28..=155 => (11 + usize::from(token - 28), 0),
            _ => return Err(invalid("invalid code-length repeat")),
        };
        let end = self.used + count;
        if end > self.nl + self.nd {
            return Err(invalid("code-length repeat overruns tree"));
        }
        self.values[self.used..end].fill(value);
        self.used = end;
        Ok(())
    }
    fn done(&self) -> bool {
        self.used == self.nl + self.nd
    }
    fn trees(&self) -> Result<Trees> {
        Trees::new(&self.values[..self.nl], &self.values[self.nl..self.used])
    }
}

fn read_dynamic(r: &mut Bits<'_>, head: &mut Vec<u8>) -> Result<Trees> {
    let nl = r.read(5)? as u8;
    let nd = r.read(5)? as u8;
    let nc = r.read(4)? as u8;
    head.extend([nl, nd, nc]);
    let mut lengths = Lengths::new(nl, nd)?;
    let mut cl = [0; 19];
    for &symbol in &CL_ORDER[..4 + nc as usize] {
        cl[symbol] = r.read(3)? as u8;
        head.push(cl[symbol]);
    }
    let decoder = Lookup::new(&Book::<19>::from_lengths(&cl)?);
    while !lengths.done() {
        let token = match decoder.read(r)? {
            16 => 16 + r.read(2)? as u8,
            17 => 20 + r.read(3)? as u8,
            18 => 28 + r.read(7)? as u8,
            symbol => symbol as u8,
        };
        lengths.push(token)?;
        head.push(token);
    }
    lengths.trees()
}

fn write_dynamic(r: &mut Cursor<'_>, w: &mut Writer<'_>) -> Result<Trees> {
    let meta = r.take(3)?;
    let (nl, nd, nc) = (meta[0], meta[1], meta[2]);
    let mut lengths = Lengths::new(nl, nd)?;
    if nc > 15 {
        return Err(invalid("bad code-length alphabet size"));
    }
    w.put(
        u32::from(nl) | (u32::from(nd) << 5) | (u32::from(nc) << 10),
        14,
    )?;
    // Up to 19 three-bit code lengths fit in a single wide write.
    let count = 4 + nc;
    let mut alphabet = 0u64;
    let mut cl = [0; 19];
    for (i, &symbol) in CL_ORDER[..usize::from(count)].iter().enumerate() {
        let n = r.byte()?;
        if n > 7 {
            return Err(invalid("invalid code-length alphabet"));
        }
        cl[symbol] = n;
        alphabet |= u64::from(n) << (3 * i);
    }
    w.put_wide(alphabet, 3 * count)?;
    let book = Book::<19>::from_lengths(&cl)?;
    while !lengths.done() {
        let t = r.byte()?;
        lengths.push(t)?;
        let (sym, bits, n) = match t {
            0..=15 => (t as usize, 0, 0),
            16..=19 => (16, t - 16, 2),
            20..=27 => (17, t - 20, 3),
            _ => (18, t - 28, 7),
        };
        let code = book.code(sym)?;
        w.put(
            u32::from(code.bits) | (u32::from(bits) << code.len),
            code.len + n,
        )?;
    }
    lengths.trees()
}

#[derive(Clone)]
pub(crate) struct Fragment {
    pub range: Range<usize>,
    pub columns: Columns,
    pub blocks: u32,
    pub prefix: u8,
    pub phase: u8,
    pub continuation: bool,
    pub whole: bool,
}

/// Cut only after a complete original block. The next fragment owns the byte
/// shared by two unaligned blocks and records its already-determined low bits.
pub(crate) fn fragments(raw: &[u8], expected: u64, target: usize) -> Result<Vec<Fragment>> {
    let mut r = Bits::new(raw);
    let mut produced = 0u64;
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut phase = 0u8;
    let mut blocks = 0u32;
    let mut c = Columns::default();
    loop {
        let op = r.read(3)? as u8;
        let kind = op >> 1;
        c.headers.push(op);
        if kind == 0 {
            c.headers.push(r.padding()?);
            let len = r.read(16)?;
            if r.read(16)? != !len {
                return Err(invalid("stored block length mismatch"));
            }
            c.headers.extend(len.to_le_bytes());
            c.literals.extend_from_slice(r.bytes(len as usize)?);
            c.positions.resize(c.literals.len(), 8);
            produced += u64::from(len);
        } else {
            let dynamic;
            let tables = match kind {
                1 => fixed_lookups(),
                2 => {
                    dynamic = read_dynamic(&mut r, &mut c.headers)?.lookups();
                    &dynamic
                }
                _ => return Err(invalid("reserved DEFLATE block type")),
            };
            let mut run = 0u32;
            let mut matches = 0;
            loop {
                let sym = tables.ll.read(&mut r)?;
                match sym {
                    0..=255 => {
                        c.literals.push(sym as u8);
                        c.positions.push((produced & 7) as u8);
                        run += 1;
                        produced += 1;
                    }
                    256 => {
                        var(&mut c.headers, matches);
                        var(&mut c.headers, run);
                        break;
                    }
                    257..=285 => {
                        let index = sym - 257;
                        let len = LBASE[index] + r.read(LEXTRA[index])?;
                        let code = tables.dd.read(&mut r)?;
                        if code >= 30 {
                            return Err(invalid("reserved distance code"));
                        }
                        let dist = DBASE[code] + r.read(DEXTRA[code])?;
                        if u64::from(dist) > produced {
                            return Err(invalid("DEFLATE distance before start"));
                        }
                        var(&mut c.runs, run);
                        run = 0;
                        matches += 1;
                        c.lengths.push((len - 3) as u8);
                        if len == 258 {
                            c.lengths.push(u8::from(sym == 284));
                        }
                        var(&mut c.distances, u32::from(dist - 1));
                        produced += u64::from(len);
                    }
                    _ => return Err(invalid("reserved literal/length code")),
                }
            }
        }
        blocks = blocks
            .checked_add(1)
            .ok_or_else(|| invalid("too many blocks"))?;
        let last = op & 1 != 0;
        if last {
            c.headers.push(r.padding()?);
        }
        let end = r.position() / 8;
        if last || end - start / 8 >= target {
            let bits = start % 8;
            let prefix = (1u8 << bits) | (raw[start / 8] & ((1u8 << bits) - 1));
            parts.push(Fragment {
                range: start / 8..end,
                columns: std::mem::take(&mut c),
                blocks,
                prefix,
                phase,
                continuation: start != 0,
                whole: start == 0 && last,
            });
            start = r.position();
            phase = (produced & 7) as u8;
            blocks = 0;
        }
        if last {
            break;
        }
    }
    if !r.at_end() || produced != expected {
        return Err(invalid("entry sizes do not match DEFLATE stream"));
    }
    Ok(parts)
}

// A length uses up to 15 Huffman bits and five extra bits. A zero width
// marks a symbol absent from this block's tree, checked only if referenced.
#[derive(Clone, Copy)]
struct EncodedLength {
    bits: u32,
    width: u8,
}

#[inline]
fn encode_length(ll: &Book<288>, length: LengthCode) -> EncodedLength {
    let code = ll.0[usize::from(length.symbol)];
    EncodedLength {
        bits: u32::from(code.bits) | (u32::from(length.extra) << code.len),
        width: if code.len == 0 {
            0
        } else {
            code.len + length.width
        },
    }
}

type LengthTable = [EncodedLength; LENGTH_CODES.len()];
static FIXED_LENGTHS: LazyLock<LengthTable> = LazyLock::new(|| length_table(&fixed().ll));

fn length_table(ll: &Book<288>) -> LengthTable {
    LENGTH_CODES.map(|length| encode_length(ll, length))
}

#[inline]
fn write_run(
    literals: &mut Literals<'_>,
    w: &mut Writer<'_>,
    ll: &Book<288>,
    count: u32,
    position: u64,
) -> Result<()> {
    let n = count as usize;
    if literals.mask == 0 {
        for &literal in literals.contiguous(n)? {
            ll.write(w, usize::from(literal))?;
        }
    } else {
        for i in 0..n {
            let byte = literals.byte_at((position as usize).wrapping_add(i))?;
            ll.write(w, usize::from(byte))?;
        }
    }
    Ok(())
}

#[inline]
fn write_matches(
    c: &mut Readers<'_>,
    w: &mut Writer<'_>,
    trees: &Trees,
    lengths: Option<&LengthTable>,
    matches: u32,
    mut produced: u64,
) -> Result<u64> {
    let mut emit = |distance_minus_one: u32| -> Result<()> {
        let (run, delta, alt) = c.sequences.next()?;
        // Fuse the last literal with the match. Runs of zero or one skip the
        // literal loop entirely. A longer run still advances the lane phase.
        if run > 1 {
            write_run(&mut c.literals, w, &trees.ll, run - 1, produced)?;
            produced += u64::from(run - 1);
        }
        let literal = if run == 0 {
            Code::default()
        } else {
            let byte = c.literals.byte_at(produced as usize)?;
            produced += 1;
            trees.ll.code(usize::from(byte))?
        };
        if alt > 1 {
            return Err(invalid("invalid length-258 variant"));
        }
        let index = usize::from(delta) + usize::from(alt);
        let length = match lengths {
            Some(table) => table[index],
            None => encode_length(&trees.ll, LENGTH_CODES[index]),
        };
        if distance_minus_one >= 32768 || u64::from(distance_minus_one) >= produced {
            return Err(invalid("invalid replay distance"));
        }
        let slot = if distance_minus_one < 4 {
            distance_minus_one
        } else {
            let hi = 31 - distance_minus_one.leading_zeros();
            2 * hi + ((distance_minus_one >> (hi - 1)) & 1)
        } as usize;
        let distance = trees.dd.0[slot];
        if length.width == 0 || distance.len == 0 {
            return Err(invalid("match absent from Huffman tree"));
        }
        let extra = distance_minus_one + 1 - u32::from(DBASE[slot]);
        let distance_bits = u64::from(distance.bits) | (u64::from(extra) << distance.len);
        let pair = u64::from(length.bits) | (distance_bits << length.width);
        w.put_wide(
            u64::from(literal.bits) | (pair << literal.len),
            literal.len + length.width + distance.len + DEXTRA[slot],
        )?;
        produced += u64::from(delta) + 3;
        Ok(())
    };
    for _ in 0..matches / 8 {
        for distance in c.distances.next_eight()? {
            emit(distance)?;
        }
    }
    for _ in 0..matches % 8 {
        emit(c.distances.next()?)?;
    }
    Ok(produced)
}

pub(crate) fn replay(
    c: &mut Readers<'_>,
    out: &mut [u8],
    packet: bool,
    mut blocks: Option<u32>,
    prefix: u8,
    continuation: bool,
    phase: u8,
) -> Result<()> {
    let mut w = Writer::new(out);
    if prefix == 0 || blocks == Some(0) {
        return Err(invalid("invalid fragment header"));
    }
    let n = 7 - prefix.leading_zeros() as u8;
    w.put(u32::from(prefix ^ (1 << n)), n)?;
    let mut produced = if continuation {
        32768u64 + u64::from(phase)
    } else {
        0
    };

    loop {
        let op = c.headers.byte()?;
        if op > 5 {
            return Err(invalid("invalid block header"));
        }
        w.put(u32::from(op), 3)?;
        if op >> 1 == 0 {
            w.pad(c.headers.byte()?)?;
            let len = u16::from_le_bytes(c.headers.take(2)?.try_into().unwrap());
            w.put(u32::from(len), 16)?;
            w.put(u32::from(!len), 16)?;
            w.bytes(c.literals.contiguous(len as usize)?)?;
            produced += u64::from(len);
        } else {
            let dynamic;
            let is_fixed = op >> 1 == 1;
            let trees = if is_fixed {
                fixed()
            } else {
                dynamic = write_dynamic(&mut c.headers, &mut w)?;
                &dynamic
            };
            let matches = c.headers.var()?;
            let tail = if packet { c.headers.var()? } else { 0 };
            if matches != 0 {
                let dynamic_lengths;
                let lengths = if is_fixed {
                    Some(&*FIXED_LENGTHS)
                } else if (matches as usize) < LENGTH_CODES.len() {
                    // A small block can encode every match with less work
                    // than preparing all 257 possible lengths.
                    None
                } else {
                    dynamic_lengths = length_table(&trees.ll);
                    Some(&dynamic_lengths)
                };
                produced = write_matches(c, &mut w, trees, lengths, matches, produced)?;
            }
            let tail = if packet {
                tail
            } else {
                c.sequences.legacy_tail()?
            };
            write_run(&mut c.literals, &mut w, &trees.ll, tail, produced)?;
            produced += u64::from(tail);
            trees.ll.write(&mut w, 256)?;
        }
        if let Some(left) = &mut blocks {
            *left -= 1;
        }
        if op & 1 != 0 {
            if blocks.is_some_and(|left| left != 0) {
                return Err(invalid("premature final block"));
            }
            w.pad(c.headers.byte()?)?;
            return w.finish();
        }
        if blocks == Some(0) {
            return w.finish_fragment();
        }
    }
}

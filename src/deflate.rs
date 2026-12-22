//! O1 decodes only DEFLATE symbols. O2 can also trace the plaintext for selected entries.
//! The client emits canonical Huffman codes from the original tables.
use crate::bytes::{invalid, var, Bits, Cursor, Result, Writer};
use crate::huffman::{fixed, fixed_lookups, Book, Code, Lookup, Trees};
use crate::tokens::{Distances, Literals, Sequences};
use std::ops::Range;
use std::sync::LazyLock;

pub(crate) mod predict;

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
    parse::<false>(raw, expected, target, &mut predict::Trace::default())
}

#[derive(Default)]
struct Cuts {
    parts: Vec<Fragment>,
    start: usize,
    plain_start: u64,
    blocks: u32,
}

impl Cuts {
    fn cut(&mut self, raw: &[u8], c: &mut Columns, at: usize, produced: u64, last: bool) {
        let bits = self.start % 8;
        let prefix = (1u8 << bits) | (raw[self.start / 8] & ((1u8 << bits) - 1));
        self.parts.push(Fragment {
            range: self.start / 8..at / 8,
            columns: std::mem::take(c),
            blocks: self.blocks,
            prefix,
            phase: (self.plain_start & 7) as u8,
            continuation: self.start != 0,
            whole: self.start == 0 && last,
        });
        self.start = at;
        self.plain_start = produced;
        self.blocks = 0;
    }
}

// Keep O1's original block boundaries. For O2 the same parser can also cut
// between tokens of one very large block. Only the enclosing block's table
// is repeated, and its bit representation is emitted by the first part only.
fn parse<const FULL: bool>(
    raw: &[u8],
    expected: u64,
    target: usize,
    trace: &mut predict::Trace,
) -> Result<Vec<Fragment>> {
    let mut r = Bits::new(raw);
    let mut produced = 0u64;
    let mut cuts = Cuts::default();
    let mut c = Columns::default();
    loop {
        let op = r.read(3)? as u8;
        let kind = op >> 1;
        let mut head = c.headers.len();
        c.headers.push(op);
        if kind == 0 {
            c.headers.push(r.padding()?);
            let len = r.read(16)?;
            if r.read(16)? != !len {
                return Err(invalid("stored block length mismatch"));
            }
            c.headers.extend(len.to_le_bytes());
            let bytes = r.bytes(len as usize)?;
            if FULL {
                trace.plain.extend_from_slice(bytes);
            } else {
                c.literals.extend_from_slice(bytes);
                c.positions.resize(c.literals.len(), 8);
            }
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
                        if FULL {
                            trace.plain.push(sym as u8);
                        } else {
                            c.literals.push(sym as u8);
                            c.positions.push((produced & 7) as u8);
                        }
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
                        if FULL {
                            trace.record(run, len, dist, sym == 284 && len == 258);
                        } else {
                            var(&mut c.runs, run);
                            c.lengths.push((len - 3) as u8);
                            if len == 258 {
                                c.lengths.push(u8::from(sym == 284));
                            }
                            var(&mut c.distances, u32::from(dist - 1));
                        }
                        run = 0;
                        matches += 1;
                        produced += u64::from(len);
                    }
                    _ => return Err(invalid("reserved literal/length code")),
                }
                if FULL {
                    if produced > expected {
                        return Err(invalid("DEFLATE exceeds declared size"));
                    }
                    if produced - cuts.plain_start >= target as u64
                        || r.position() / 8 - cuts.start / 8 >= target
                    {
                        // Keep the next piece even when only the EOB is left.
                        // A short last word is completed by the following fragment.
                        let mut resume = c.headers[head..].to_vec();
                        resume[0] = op | predict::RESUME;
                        c.headers[head] |= predict::MORE;
                        var(&mut c.headers, matches);
                        var(&mut c.headers, run);
                        cuts.blocks += 1;
                        cuts.cut(raw, &mut c, r.position(), produced, false);
                        trace.cut();
                        c.headers = resume;
                        head = 0;
                        matches = 0;
                        run = 0;
                    }
                }
            }
        }
        cuts.blocks = cuts
            .blocks
            .checked_add(1)
            .ok_or_else(|| invalid("too many blocks"))?;
        let last = op & 1 != 0;
        if last {
            c.headers.push(r.padding()?);
        }
        if last
            || r.position() / 8 - cuts.start / 8 >= target
            || (FULL && produced - cuts.plain_start >= target as u64)
        {
            cuts.cut(raw, &mut c, r.position(), produced, last);
            if FULL {
                trace.cut();
            }
        }
        if last {
            break;
        }
    }
    if !r.at_end() || produced != expected {
        return Err(invalid("entry sizes do not match DEFLATE stream"));
    }
    Ok(cuts.parts)
}

// The low byte holds the width (zero for a missing symbol). Up to 15 code
// bits and 5 extra bits fit above it. Read both with one table load.
#[derive(Clone, Copy)]
struct EncodedLength(u32);

impl EncodedLength {
    #[inline]
    fn bits(self) -> u32 {
        self.0 >> 8
    }
    #[inline]
    fn width(self) -> u8 {
        self.0 as u8
    }
}

#[inline]
fn encode_length(ll: &Book<288>, length: LengthCode) -> EncodedLength {
    let code = ll.0[usize::from(length.symbol)];
    let bits = u32::from(code.bits) | (u32::from(length.extra) << code.len);
    let width = if code.len == 0 {
        0
    } else {
        code.len + length.width
    };
    EncodedLength((bits << 8) | u32::from(width))
}

type LengthTable = [EncodedLength; LENGTH_CODES.len()];
static FIXED_LENGTHS: LazyLock<LengthTable> = LazyLock::new(|| length_table(&fixed().ll));

fn length_table(ll: &Book<288>) -> LengthTable {
    LENGTH_CODES.map(|length| encode_length(ll, length))
}

// Like libdeflate's full length codewords, each entry already contains
// the extra bits. Both replay modes also preserve DEFLATE's second 258.
#[inline]
fn block_lengths<'a>(
    ll: &Book<288>,
    is_fixed: bool,
    matches: u32,
    storage: &'a mut Option<LengthTable>,
) -> Option<&'a LengthTable> {
    if is_fixed {
        Some(&FIXED_LENGTHS)
    } else if (matches as usize) < LENGTH_CODES.len() {
        // Small blocks cost less to encode on demand than to tabulate.
        None
    } else {
        Some(storage.insert(length_table(ll)))
    }
}

#[inline(always)]
fn match_length(ll: &Book<288>, lengths: Option<&LengthTable>, index: usize) -> EncodedLength {
    match lengths {
        Some(table) => table[index],
        None => encode_length(ll, LENGTH_CODES[index]),
    }
}

// Codes are already in emission order. Build two independent pairs of at
// most 30 bits each. The writer handles carry from a preceding partial byte.
#[inline(always)]
fn write_four_literals(w: &mut Writer<'_>, ll: &Book<288>, [a, b, c, d]: [u8; 4]) -> Result<()> {
    let a = ll.code(usize::from(a))?;
    let b = ll.code(usize::from(b))?;
    let c = ll.code(usize::from(c))?;
    let d = ll.code(usize::from(d))?;
    let ab = u32::from(a.bits) | (u32::from(b.bits) << a.len);
    let cd = u32::from(c.bits) | (u32::from(d.bits) << c.len);
    let ab_len = a.len + b.len;
    w.put_wide(
        u64::from(ab) | (u64::from(cd) << ab_len),
        ab_len + c.len + d.len,
    )
}

#[inline]
fn write_literals(w: &mut Writer<'_>, ll: &Book<288>, bytes: &[u8]) -> Result<()> {
    let (groups, tail) = bytes.as_chunks::<4>();
    for &group in groups {
        write_four_literals(w, ll, group)?;
    }
    for &literal in tail {
        ll.write(w, usize::from(literal))?;
    }
    Ok(())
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
        write_literals(w, ll, literals.contiguous(n)?)?;
    } else {
        let mut pos = position as usize;
        for _ in 0..n / 4 {
            let group = [
                literals.byte_at(pos)?,
                literals.byte_at(pos.wrapping_add(1))?,
                literals.byte_at(pos.wrapping_add(2))?,
                literals.byte_at(pos.wrapping_add(3))?,
            ];
            write_four_literals(w, ll, group)?;
            pos = pos.wrapping_add(4);
        }
        for _ in 0..n % 4 {
            let byte = literals.byte_at(pos)?;
            ll.write(w, usize::from(byte))?;
            pos = pos.wrapping_add(1);
        }
    }
    Ok(())
}

// d is distance minus one. Setting bit 1 keeps the extra width at zero
// for d < 4. Otherwise the top two bits select one of two symbols at
// this width and the low bits are the payload.
#[inline]
fn distance_parts(d: u32) -> (usize, u8, u32) {
    debug_assert!(d < 32768);
    let width = 30 - (d | 2).leading_zeros();
    let slot = 2 * width + (d >> width);
    let extra = d & ((1 << width) - 1);
    (slot as usize, width as u8, extra)
}

#[inline(always)]
fn match_bits(trees: &Trees, length: EncodedLength, distance_minus_one: u32) -> Result<(u64, u8)> {
    let (slot, extra_width, extra) = distance_parts(distance_minus_one);
    let distance = trees.dd.0[slot];
    if length.width() == 0 || distance.len == 0 {
        return Err(invalid("match absent from Huffman tree"));
    }
    let distance_bits = u64::from(distance.bits) | (u64::from(extra) << distance.len);
    let pair = u64::from(length.bits()) | (distance_bits << length.width());
    Ok((pair, length.width() + distance.len + extra_width))
}

#[inline]
fn write_matches<'a>(
    c: &mut Readers<'_>,
    mut w: Writer<'a>,
    trees: &Trees,
    lengths: Option<&LengthTable>,
    matches: u32,
    mut produced: u64,
) -> Result<(u64, Writer<'a>)> {
    // Use the same inner loop for full batches and the last 1..7 matches.
    // This keeps the bit writer in the loop instead of calling it per token.
    let mut remaining = matches as usize;
    while remaining != 0 {
        let count = remaining.min(8);
        let distances = if count == 8 {
            c.distances.next_eight()?
        } else {
            let mut batch = [0; 8];
            for distance in &mut batch[..count] {
                *distance = c.distances.next()?;
            }
            batch
        };
        for &distance_minus_one in &distances[..count] {
            let (run, delta, alt) = c.sequences.next()?;
            // Only the last literal is fused with the match. For two literals
            // write the first directly, avoiding a one-byte run and its loop.
            if run == 2 {
                let byte = c.literals.byte_at(produced as usize)?;
                trees.ll.write(&mut w, usize::from(byte))?;
                produced += 1;
            } else if run > 2 {
                write_run(&mut c.literals, &mut w, &trees.ll, run - 1, produced)?;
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
            let length = match_length(&trees.ll, lengths, index);
            if distance_minus_one >= 32768 || u64::from(distance_minus_one) >= produced {
                return Err(invalid("invalid replay distance"));
            }
            let (pair, width) = match_bits(trees, length, distance_minus_one)?;
            w.put_wide(
                u64::from(literal.bits) | (pair << literal.len),
                literal.len + width,
            )?;
            produced += u64::from(delta) + 3;
        }
        remaining -= count;
    }
    Ok((produced, w))
}

pub(crate) fn replay(
    c: &mut Readers<'_>,
    out: &mut [u8],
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
            let tail = c.headers.var()?;
            if matches != 0 {
                let mut storage = None;
                let lengths = block_lengths(&trees.ll, is_fixed, matches, &mut storage);
                (produced, w) = write_matches(c, w, trees, lengths, matches, produced)?;
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::pack_literals;

    fn literal_layout(bytes: &[u8], start: u8, layout: u8) -> Vec<u8> {
        if layout == 0 {
            return bytes.to_vec();
        }
        let positions: Vec<_> = (0..bytes.len())
            .map(|i| (usize::from(start) + i) as u8 & 7)
            .collect();
        pack_literals(bytes, &positions, layout)
    }

    #[test]
    fn distance_parts_match_all_decode_table_entries() {
        for (slot, (&base, &width)) in DBASE.iter().zip(&DEXTRA).enumerate() {
            for extra in 0..1u32 << width {
                let distance = u32::from(base) + extra;
                assert_eq!(distance_parts(distance - 1), (slot, width, extra));
            }
        }
    }

    #[test]
    fn packed_lengths_include_all_extra_bits_and_the_other_258() {
        let book = Book::<288>::from_lengths(&[15; 288]).unwrap();
        let table = length_table(&book);
        for (i, &entry) in table.iter().enumerate() {
            let len = 3 + i.min(255) as u16;
            let slot = if i == 256 {
                27 // Symbol 284, length 227 plus 31.
            } else {
                LBASE.partition_point(|&base| base <= len) - 1
            };
            let code = book.code(257 + slot).unwrap();
            let extra = u32::from(len - LBASE[slot]);
            assert_eq!(entry.bits(), u32::from(code.bits) | (extra << code.len));
            assert_eq!(entry.width(), code.len + LEXTRA[slot]);
        }
        let absent = Book::<288>::from_lengths(&[]).unwrap();
        assert!(length_table(&absent).iter().all(|c| c.width() == 0));
    }

    #[test]
    fn match_batches_preserve_order_and_every_tail_length() {
        // A fixed block with alternating distances 1 and 257+i. Each match
        // expands to 258 bytes, so the longer distances are valid after i=0.
        // Write each symbol separately to check the fused replay loop.
        let trees = fixed();
        for n in 0..=24usize {
            let bits = 3 + n * (8 + 8 + 5) + (n / 2) * 7 + 7;
            let mut raw = vec![0; bits.div_ceil(8)];
            let mut w = Writer::new(&mut raw);
            w.put(3, 3).unwrap();
            for i in 0..n {
                trees.ll.write(&mut w, 65 + i).unwrap();
                trees.ll.write(&mut w, 285).unwrap();
                if i % 2 == 0 {
                    trees.dd.write(&mut w, 0).unwrap();
                } else {
                    trees.dd.write(&mut w, 16).unwrap();
                    w.put(i as u32, 7).unwrap();
                }
            }
            trees.ll.write(&mut w, 256).unwrap();
            w.pad(0).unwrap();
            w.finish().unwrap();

            let parts = fragments(&raw, (259 * n) as u64, usize::MAX).unwrap();
            let c = &parts[0].columns;
            let [split, dictionary] = crate::tokens::pack_distances(&c.distances).unwrap();
            for (mode, data) in [(0, &c.distances), (1, &split), (2, &dictionary)] {
                let mut readers = Readers {
                    headers: Cursor(&c.headers),
                    sequences: Sequences::new(&c.runs, &c.lengths, 0).unwrap(),
                    distances: Distances::new(data, mode).unwrap(),
                    literals: Literals::new(&c.literals, 0).unwrap(),
                };
                let mut out = vec![0; raw.len()];
                replay(&mut readers, &mut out, None, 1, false, 0).unwrap();
                assert_eq!(out, raw, "matches={n}, distance mode={mode}");
                assert!(readers.distances.empty() && readers.sequences.empty());
            }
        }
    }

    #[test]
    fn batched_literals_match_scalar_writes_at_every_bit_offset() {
        // The first quartet needs 60 bits. With four or more preceding
        // bits it fills or crosses the word boundary. Vary the tail too.
        let lengths = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 15, 15, 15];
        let book = Book::<288>::from_lengths(&lengths).unwrap();
        let input = [13, 14, 15, 16, 0, 4, 9, 12, 16, 15, 14, 13];
        for n in 0..=input.len() {
            let bytes = &input[..n];
            let bits: usize = bytes
                .iter()
                .map(|&x| usize::from(lengths[x as usize]))
                .sum();
            for offset in 0..8u8 {
                let prefix = (1 << offset) - 1;
                let mut expected = vec![0; (bits + usize::from(offset)).div_ceil(8)];
                let mut scalar = Writer::new(&mut expected);
                scalar.put(prefix, offset).unwrap();
                for &byte in bytes {
                    book.write(&mut scalar, usize::from(byte)).unwrap();
                }
                scalar.pad(0).unwrap();
                scalar.finish().unwrap();

                for layout in 0..=3 {
                    let packed = literal_layout(bytes, offset, layout);
                    let mut literals = Literals::new(&packed, layout).unwrap();
                    let mut out = vec![0; expected.len()];
                    let mut writer = Writer::new(&mut out);
                    writer.put(prefix, offset).unwrap();
                    write_run(
                        &mut literals,
                        &mut writer,
                        &book,
                        n as u32,
                        u64::from(offset),
                    )
                    .unwrap();
                    writer.pad(0).unwrap();
                    writer.finish().unwrap();
                    assert!(literals.empty(), "n={n}, offset={offset}, layout={layout}");
                    assert_eq!(out, expected, "n={n}, offset={offset}, layout={layout}");
                }
            }
        }
    }

    #[test]
    fn batched_literals_reject_missing_symbols_and_truncated_lanes() {
        let book = Book::<288>::from_lengths(&[1, 1]).unwrap();
        for layout in 0..=3 {
            for input in [&[0, 1, 0, 2][..], &[0, 1, 0][..]] {
                let packed = literal_layout(input, 7, layout);
                let mut literals = Literals::new(&packed, layout).unwrap();
                let mut out = [0; 8];
                assert!(write_run(&mut literals, &mut Writer::new(&mut out), &book, 4, 7).is_err());
            }
        }
    }
}

//! Deterministic LZ77 prediction for structured entries. The encoder compares every guess with
//! the original token. A miss can always be represented literally, including
//! references into a previous independently scheduled piece.
use super::{
    block_lengths, fixed, match_bits, match_length, parse, write_dynamic, write_literals, Fragment,
    LengthTable, Trees, Writer,
};
use crate::bytes::{invalid, var, Cursor, Result};
use crate::structured::{finish, lanes, put_lanes};
use std::{io, ops::Range};

mod stone;

// Upper bits of the internal block descriptor. The low three bits are the
// original DEFLATE BFINAL/BTYPE. These flags never enter the output stream.
pub(super) const RESUME: u8 = 8;
pub(super) const MORE: u8 = 16;
const WINDOW: usize = 1 << 15;
// Keep the same scheduling reservation so packet eligibility stays stable.
// A single allocation holds two hash heads and two rings of backwards distances.
pub(crate) const TABLE_BYTES: usize = 512 << 10;
const DEPTH: usize = 16;
const BATCH: usize = 8 << 10;
// A match is at most 258 bytes. The last four-byte suffix examined starts
// at most 255 bytes ahead. The implicit one-byte lazy probe also fits.
const LOOKAHEAD: usize = 256;
const HEADS: usize = WINDOW + 2 * WINDOW;
const NEAR_RING: usize = WINDOW;
const CHAIN_RING: usize = 2 * WINDOW;
const INDEX_WORDS: usize = HEADS + NEAR_RING + CHAIN_RING;
const _: () = {
    assert!(BATCH + LOOKAHEAD <= NEAR_RING);
    assert!(WINDOW + BATCH + LOOKAHEAD <= CHAIN_RING);
    assert!(NEAR_RING.is_multiple_of(BATCH) && CHAIN_RING.is_multiple_of(BATCH));
    assert!(WINDOW + BATCH + LOOKAHEAD <= u16::MAX as usize);
    assert!(INDEX_WORDS * size_of::<u16>() <= TABLE_BYTES);
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Token {
    len: u16,
    dist: u16,
}

struct Decision {
    at: u32,
    run: u32,
    token: Token,
    alt: bool,
}

#[derive(Default)]
pub(super) struct Trace {
    pub(super) plain: Vec<u8>,
    decisions: Vec<Decision>,
    pieces: Vec<(Range<usize>, Vec<Decision>)>,
    start: usize,
}

impl Trace {
    pub(super) fn record(&mut self, run: u32, len: u16, dist: u16, alt: bool) {
        self.decisions.push(Decision {
            at: (self.plain.len() - self.start) as u32,
            run,
            token: Token { len, dist },
            alt,
        });
        // DEFLATE permits overlapping copies, e.g. len=258, distance=1.
        let from = self.plain.len() - dist as usize;
        let mut left = len as usize;
        while left > 0 {
            let n = left.min(self.plain.len() - from);
            self.plain.extend_from_within(from..from + n);
            left -= n;
        }
    }

    pub(super) fn cut(&mut self) {
        let end = self.plain.len();
        self.pieces
            .push((self.start..end, std::mem::take(&mut self.decisions)));
        self.start = end;
    }
}

pub(crate) struct Piece {
    pub range: Range<usize>,
    pub plain: Range<usize>,
    pub corrections: Vec<u8>,
    pub context: Vec<u8>,
}

/// Server only. The callbacks below are specialized out of the O1 parser.
pub(crate) fn expand<const DUAL: bool>(
    raw: &[u8],
    expected: u64,
    target: usize,
) -> Result<(Vec<u8>, Vec<Piece>)> {
    let mut trace = Trace::default();
    let parts = parse::<true>(raw, expected, target, &mut trace)?;
    let mut pieces = Vec::with_capacity(parts.len());
    for (f, (plain, decisions)) in parts.into_iter().zip(trace.pieces) {
        let corrections = encode(&trace.plain[plain.clone()], &decisions, &f)?;
        let context = if DUAL {
            stone::encode(&trace.plain[plain.clone()], &decisions, &f)?
        } else {
            Vec::new()
        };
        pieces.push(Piece {
            context,
            range: f.range,
            plain,
            corrections,
        });
    }
    Ok((trace.plain, pieces))
}

// Build links in batches. Each position records the previous head *before*
// its own insertion. Queries see the same history as an online matcher even
// though the heads may already describe the next few KiB of plaintext.
type Predictor<'a> = MatchIndex<'a, INDEX_WORDS>;
struct MatchIndex<'a, const N: usize> {
    src: &'a [u8],
    index: Box<[u16; N]>,
    inserted: usize,
    // Exclusive end of positions with suffix and context links available.
    ready: usize,
    base: usize,
}

impl<'a, const N: usize> MatchIndex<'a, N> {
    const HEADS: usize = N - NEAR_RING - CHAIN_RING;
    const H3: usize = Self::HEADS - 2 * WINDOW;

    fn new(src: &'a [u8]) -> Result<Self> {
        let mut index = Vec::new();
        index
            .try_reserve_exact(N)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        index.resize(N, 0);
        Ok(Self {
            src,
            index: index
                .into_boxed_slice()
                .try_into()
                .map_err(|_| invalid("incorrect predictor table size"))?,
            inserted: 0,
            ready: 0,
            base: 0,
        })
    }

    #[inline(always)]
    fn full_word(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.src[at..at + 4].try_into().unwrap())
    }

    #[inline(always)]
    fn word(&self, at: usize) -> u32 {
        match self.src[at..].first_chunk::<4>() {
            Some(bytes) => u32::from_le_bytes(*bytes),
            None => self.partial_word(at),
        }
    }

    #[cold]
    fn partial_word(&self, at: usize) -> u32 {
        let mut bytes = [0; 4];
        let tail = &self.src[at..];
        bytes[..tail.len()].copy_from_slice(tail);
        u32::from_le_bytes(bytes)
    }

    #[inline]
    fn three(word: u32) -> usize {
        (word.wrapping_mul(0x35a7_bd00) >> (32 - Self::H3.ilog2())) as usize
    }
    #[inline]
    fn four(word: u32) -> usize {
        Self::H3 + (word.wrapping_mul(0x9e37_79b1) >> 16) as usize
    }

    #[inline(always)]
    fn insert(&mut self, i: usize, word: u32) {
        let three = Self::three(word);
        let four = Self::four(word);
        let current = (i + 1 - self.base) as u16;
        let near = self.index[three];
        let delta = current - near;
        self.index[Self::HEADS + (i & (NEAR_RING - 1))] =
            if N == INDEX_WORDS || (near > 0 && delta <= WINDOW as u16) {
                delta
            } else {
                0
            };
        self.index[Self::HEADS + NEAR_RING + (i & (CHAIN_RING - 1))] = current - self.index[four];
        self.index[three] = current;
        self.index[four] = current;
    }

    // Compute adjacent hashes together
    // but publish the heads in order, including collisions within the group.
    fn insert_groups<const LANES: usize, const BYTES: usize>(&mut self, start: usize, n: usize) {
        // A batch starts on a BATCH boundary, so neither ring wraps here.
        let (heads, rings) = self.index.split_at_mut(Self::HEADS);
        let (short, long) = heads.split_at_mut(Self::H3);
        let (near, chain) = rings.split_at_mut(NEAR_RING);
        let i = start & (NEAR_RING - 1);
        let j = start & (CHAIN_RING - 1);
        let groups = near[i..i + n].as_chunks_mut::<LANES>().0;
        let links = chain[j..j + n].as_chunks_mut::<LANES>().0;
        let words = self.src[start..start + n + 3].windows(BYTES).step_by(LANES);
        for (group, ((a, b), bytes)) in groups.iter_mut().zip(links).zip(words).enumerate() {
            let block: &[u8; BYTES] = bytes.try_into().unwrap();
            let keys: [u32; LANES] =
                std::array::from_fn(|k| u32::from_le_bytes(block[k..k + 4].try_into().unwrap()));
            let h3 = keys.map(Self::three);
            let h4 = keys.map(Self::four);
            for k in 0..LANES {
                let current = (start - self.base + LANES * group + k + 1) as u16;
                let near = std::mem::replace(&mut short[h3[k]], current);
                let delta = current - near;
                a[k] = if N == INDEX_WORDS || ((near > 0) & (delta <= WINDOW as u16)) {
                    delta
                } else {
                    0
                };
                b[k] = current - std::mem::replace(&mut long[h4[k] - Self::H3], current);
            }
        }
    }

    #[inline(always)]
    fn advance(&mut self, pos: usize) {
        if pos >= self.ready {
            self.fill(pos);
        }
    }

    #[inline(never)]
    fn fill(&mut self, pos: usize) {
        while pos + LOOKAHEAD > self.inserted && self.inserted < self.src.len() {
            let start = self.inserted;
            let end = (start + BATCH).min(self.src.len());
            if end - self.base > u16::MAX as usize {
                // Heads store position + 1 relative to base, with 0 for an
                // empty bucket. A query can still be LOOKAHEAD bytes behind
                // start. Retain its full window. Distances need no rebasing.
                let base = start - (WINDOW + LOOKAHEAD);
                let delta = (base - self.base) as u16;
                for head in &mut self.index[..Self::HEADS] {
                    *head = head.saturating_sub(delta);
                }
                self.base = base;
            }
            let lanes = if N == INDEX_WORDS { 4 } else { 8 };
            let full = (end - start).min((self.src.len() - start).saturating_sub(3)) & !(lanes - 1);
            if full != 0 {
                if N == INDEX_WORDS {
                    self.insert_groups::<4, 7>(start, full);
                } else {
                    self.insert_groups::<8, 11>(start, full);
                }
            }
            for i in start + full..end {
                self.insert(i, self.word(i));
            }
            self.inserted = end;
        }
        self.ready = if self.inserted == self.src.len() {
            self.inserted
        } else {
            self.inserted + 1 - LOOKAHEAD
        };
    }

    // A link is the previous position plus one. An expired link is always
    // at or below the search cutoff. The chain only goes backwards.
    #[inline(always)]
    fn previous(&self, at: usize) -> usize {
        at + 1 - usize::from(self.index[Self::HEADS + NEAR_RING + (at & (CHAIN_RING - 1))])
    }

    #[inline(always)]
    fn last_three(&self, pos: usize) -> usize {
        let d = usize::from(self.index[Self::HEADS + (pos & (NEAR_RING - 1))]);
        if N == INDEX_WORDS && d > pos.min(WINDOW) {
            0
        } else {
            d
        }
    }

    #[inline(always)]
    fn length(&self, pos: usize, d: usize) -> usize {
        self.extend::<0>(pos, d)
    }

    // A chain candidate has already passed the four-byte prefix test. A
    // corrected distance may point anywhere, so it must start at byte zero.
    #[inline(always)]
    fn extend<const KNOWN: usize>(&self, pos: usize, d: usize) -> usize {
        let mut n = KNOWN;
        let cap = (self.src.len() - pos).min(258);
        let a = &self.src[pos..pos + cap];
        let b = &self.src[pos - d..pos - d + cap];
        if N != INDEX_WORDS && n + 8 <= cap {
            let x = u64::from_le_bytes(a[n..n + 8].try_into().unwrap());
            let y = u64::from_le_bytes(b[n..n + 8].try_into().unwrap());
            if x != y {
                return n + (x ^ y).trailing_zeros() as usize / 8;
            }
            n += 8;
        }
        while n + 8 <= cap {
            let x = u64::from_le_bytes(a[n..n + 8].try_into().unwrap());
            let y = u64::from_le_bytes(b[n..n + 8].try_into().unwrap());
            if x != y {
                return n + (x ^ y).trailing_zeros() as usize / 8;
            }
            n += 8;
        }
        while n < cap && a[n] == b[n] {
            n += 1;
        }
        n
    }

    #[inline(always)]
    fn same_prefix(&self, a: usize, b: usize, n: usize) -> bool {
        let x = &self.src[a..a + n];
        let y = &self.src[b..b + n];
        // Two overlapping loads cover every byte of a bounded lazy probe.
        debug_assert!((4..=32).contains(&n));
        if n <= 8 {
            return (x.first_chunk::<4>() == y.first_chunk::<4>())
                & (x.last_chunk::<4>() == y.last_chunk::<4>());
        }
        if n <= 16 {
            return (x.first_chunk::<8>() == y.first_chunk::<8>())
                & (x.last_chunk::<8>() == y.last_chunk::<8>());
        }
        (x.first_chunk::<16>() == y.first_chunk::<16>())
            & (x.last_chunk::<16>() == y.last_chunk::<16>())
    }

    #[inline(always)]
    fn find_four(
        &self,
        pos: usize,
        mut depth: usize,
        cap: usize,
        word: u32,
        oldest: usize,
    ) -> Token {
        let mut link = self.previous(pos);
        while link > oldest && depth != 0 {
            let at = link - 1;
            depth -= 1;
            link = self.previous(at);
            if self.full_word(at) == word {
                let n = self.extend::<4>(pos, pos - at);
                let best = Token {
                    len: n as u16,
                    dist: (pos - at) as u16,
                };
                if n == cap || depth == 0 || link <= oldest {
                    return best;
                }
                return self.improve(pos, depth, cap, word, oldest, best);
            }
        }
        Token::default()
    }

    // Separate the first four-byte search from the more expensive search for
    // an improvement, as in libdeflate's hc_matchfinder. A failed prefix still
    // costs one probe. The prefix/suffix choice and tie order are part of O2.
    #[inline(never)]
    fn improve(
        &self,
        pos: usize,
        mut depth: usize,
        cap: usize,
        word: u32,
        oldest: usize,
        mut best: Token,
    ) -> Token {
        while depth != 0 && (best.len as usize) < cap {
            let mut link = self.previous(pos - best.dist as usize);
            if link <= oldest {
                break;
            }
            // A longer match must include the four bytes ending one byte
            // beyond best. This word is in bounds because best.len < cap.
            let offset = best.len as usize - 3;
            let suffix = self.full_word(pos + offset);
            // The original profile scores absolute hash positions and
            // skips links newer than pos. The wider index scores the start
            // of the aligned match. The tie rule is part of the bitstream.
            let mut tail = self.previous(pos + offset);
            let use_suffix = if N == INDEX_WORDS {
                while tail > pos {
                    tail = self.previous(tail - 1);
                }
                tail < link
            } else {
                tail < link + offset
            };
            let shift = if use_suffix { offset } else { 0 };
            if use_suffix {
                link = tail;
            }
            loop {
                if link <= oldest + shift || depth == 0 {
                    return best;
                }
                let slot = link - 1;
                let at = slot - shift;
                link = self.previous(slot);
                depth -= 1;
                // Both words are in bounds and independent. Issue both loads.
                if (self.full_word(at + offset) == suffix) & (self.full_word(at) == word) {
                    let n = self.extend::<4>(pos, pos - at);
                    if n > best.len as usize {
                        best = Token {
                            len: n as u16,
                            dist: (pos - at) as u16,
                        };
                        break;
                    }
                }
            }
        }
        best
    }

    #[inline(always)]
    fn guess(&self, pos: usize, depth: usize, lazy: bool) -> Token {
        let cap = self.src.len() - pos;
        let near = self.last_three(pos);
        // Every four-byte match also has an entry in the three-byte bucket.
        if near == 0 || cap < 3 {
            return Token::default();
        }
        let oldest = pos.saturating_sub(WINDOW);
        let limit = if lazy { 4096 } else { WINDOW };
        let first = self.previous(pos);
        if first <= oldest && near > limit {
            return Token::default();
        }
        let word = self.word(pos);
        let mut best = Token::default();
        if cap >= 4 && first > oldest {
            best = self.find_four(pos, depth, cap.min(258), word, oldest);
        }
        if best.dist == 0 {
            // Even for a three-byte input tail, the earlier position has four bytes.
            if near > limit || (self.full_word(pos - near) ^ word) & 0xff_ffff != 0 {
                return best;
            }
            best = Token {
                len: 3,
                dist: near as u16,
            };
        }
        // One-byte lookahead. A longer next match favors a literal here.
        let len = best.len as usize;
        if lazy && len < 32 && len + 1 < cap {
            let next = self.previous(pos + 1);
            if next > oldest && self.same_prefix(next - 1, pos + 1, len + 1) {
                return Token::default();
            }
        }
        best
    }
}

// A control describes one exception followed by a run of correct predictions.
// The first is a dummy literal, allowing an initial run without an exception.
// Even controls denote literals. Odd controls select one of four distances.
const NORMAL: u8 = 1;
const NEAR: u8 = 3;
const FIRST: u8 = 5;
const EXPLICIT: u8 = 7;
const SHORTER: u8 = 8;

fn control(ctrl: &mut Vec<u8>, extra: &mut Vec<u8>, code: u8, hits: u32) {
    let (shift, cap) = if code == 0 { (1, 127) } else { (4, 15) };
    ctrl.push(code | ((hits.min(cap) as u8) << shift));
    if hits >= cap {
        var(extra, hits - cap);
    }
}

fn encode(plain: &[u8], decisions: &[Decision], f: &Fragment) -> Result<Vec<u8>> {
    let mut pr = Predictor::new(plain)?;
    let [mut ctrl, mut extra, mut distances, mut lengths, mut alt] =
        std::array::from_fn(|_| Vec::new());
    let mut hits = 0;
    let mut code = 0;
    for &Decision {
        at,
        run,
        token,
        alt: variant,
    } in decisions
    {
        let pos = at as usize;
        // Last literals in a block and stored blocks are implicit in the header.
        for p in pos - run as usize..pos {
            pr.advance(p);
            if pr.guess(p, DEPTH, true).dist == 0 {
                hits += 1;
            } else {
                control(&mut ctrl, &mut extra, code, hits);
                hits = 0;
                code = 0;
            }
        }
        pr.advance(pos);
        if token.len == 258 {
            alt.push(u8::from(variant));
        }
        if pr.guess(pos, DEPTH, true) == token {
            hits += 1;
            continue;
        }
        control(&mut ctrl, &mut extra, code, hits);
        hits = 0;
        let d = token.dist as usize;
        if d > pos {
            // Exact distance and length for a cross-fragment match. No previous
            // plaintext or dictionary is required on the restoring client.
            code = EXPLICIT;
            distances.extend(token.dist.to_le_bytes());
            lengths.push((token.len - 3) as u8);
            continue;
        }
        let mut diff = pr.length(pos, d) - token.len as usize;
        code = if pr.last_three(pos) == d {
            NEAR
        } else if pr.guess(pos, DEPTH, false).dist == token.dist {
            // The common case is one byte shorter. Zero (only the lazy
            // decision changed) is represented by the unused byte 255.
            diff = (diff as u8).wrapping_sub(1) as usize;
            NORMAL
        } else if pr.guess(pos, 1, false) == token {
            FIRST
        } else {
            distances.extend(token.dist.to_le_bytes());
            EXPLICIT
        };
        if diff != 0 {
            code |= SHORTER;
            lengths.push(diff as u8);
        }
    }
    control(&mut ctrl, &mut extra, code, hits);
    let mut body = vec![f.prefix, u8::from(f.continuation)];
    var(&mut body, f.blocks);
    put_lanes(
        &mut body,
        &[
            &f.columns.headers,
            &ctrl,
            &extra,
            &distances,
            &lengths,
            &alt,
        ],
    );
    Ok(body)
}

struct Decisions<'a> {
    ctrl: Cursor<'a>,
    extra: Cursor<'a>,
    distances: Cursor<'a>,
    lengths: Cursor<'a>,
    alt: Cursor<'a>,
    hits: u32,
    state: u64,
    continuation: bool,
}

impl Decisions<'_> {
    #[inline]
    fn control(&mut self) -> Result<u8> {
        let value = self.ctrl.byte()?;
        let (code, n, cap) = if value & 1 == 0 {
            (0, value >> 1, 127)
        } else {
            (value & 15, value >> 4, 15)
        };
        self.hits = u32::from(n);
        if n == cap {
            self.hits = self
                .hits
                .checked_add(self.extra.var()?)
                .ok_or_else(|| invalid("prediction run overflow"))?;
        }
        Ok(code)
    }

    #[inline(always)]
    fn next(&mut self, pr: &mut Predictor<'_>, pos: usize) -> Result<Token> {
        pr.advance(pos);
        if self.hits > 0 {
            self.hits -= 1;
            return Ok(pr.guess(pos, DEPTH, true));
        }
        self.correction(pr, pos)
    }

    // Keep parsing the correction columns off the predicted-token path.
    #[inline(never)]
    fn correction(&mut self, pr: &Predictor<'_>, pos: usize) -> Result<Token> {
        let code = self.control()?;
        if code == 0 {
            return Ok(Token::default());
        }
        let mut matched = None;
        let d = match code & 7 {
            NORMAL | FIRST => {
                let depth = if code & 7 == NORMAL { DEPTH } else { 1 };
                let t = pr.guess(pos, depth, false);
                // A four-byte probe extends to the full match. A three-byte
                // fallback may still match more bytes than were probed.
                matched = (t.len >= 4).then_some(t.len as usize);
                t.dist as usize
            }
            NEAR => pr.last_three(pos),
            EXPLICIT => u16::from_le_bytes(self.distances.take(2)?.try_into().unwrap()) as usize,
            _ => return Err(invalid("bad distance predictor")),
        };
        if d == 0 || d > WINDOW {
            return Err(invalid("bad predicted distance"));
        }
        let len = if d > pos {
            if !self.continuation || code != EXPLICIT {
                return Err(invalid("missing match history"));
            }
            3 + self.lengths.byte()? as usize
        } else {
            let extra = if code & SHORTER != 0 {
                self.lengths.byte()?
            } else {
                0
            };
            let diff = extra.wrapping_add(u8::from(code & 7 == NORMAL));
            matched
                .unwrap_or_else(|| pr.length(pos, d))
                .saturating_sub(usize::from(diff))
        };
        if !(3..=258).contains(&len) || len > pr.src.len() - pos {
            return Err(invalid("bad predicted length"));
        }
        Ok(Token {
            len: len as u16,
            dist: d as u16,
        })
    }

    // One loop for literals and matches. Only matches count against the
    // block header. Emit immediately so long literal runs need no buffer.
    #[inline(never)]
    fn write_matches(
        &mut self,
        plain: &[u8],
        mut pos: usize,
        mut matches: u32,
        (trees, lengths): (&Trees, Option<&LengthTable>),
        w: &mut Writer<'_>,
        mut next: impl FnMut(&mut Self, usize) -> Result<Token>,
    ) -> Result<usize> {
        while matches > 0 {
            if pos >= plain.len() {
                return Err(invalid("missing predicted match"));
            }
            let t = next(self, pos)?;
            if t.dist == 0 {
                trees.ll.write(w, usize::from(plain[pos]))?;
                pos += 1;
                continue;
            }
            let variant = if t.len == 258 { self.alt.byte()? } else { 0 };
            if variant > 1 {
                return Err(invalid("invalid predicted length variant"));
            }
            let index = usize::from(t.len - 3) + usize::from(variant);
            let length = match_length(&trees.ll, lengths, index);
            let (bits, width) = match_bits(trees, length, u32::from(t.dist - 1))?;
            w.put_short(bits, width)?;
            pos += t.len as usize;
            matches -= 1;
        }
        Ok(pos)
    }
}

pub(crate) fn replay<const DUAL: bool>(body: &[u8], plain: &[u8], out: &mut [u8]) -> Result<()> {
    let mut body = Cursor(body);
    let prefix = body.byte()?;
    let flags = body.byte()?;
    let continuation = flags & 1;
    let blocks = body.var()?;
    if prefix == 0 || blocks == 0 || (continuation == 0 && prefix != 1) {
        return Err(invalid("invalid prediction fragment"));
    }
    let [mut headers, ctrl, extra, distances, lengths, alt] = lanes(&mut body)?;
    finish(&[body])?;
    let mut corrections = Decisions {
        ctrl,
        extra,
        distances,
        lengths,
        alt,
        hits: 0,
        state: 0,
        continuation: continuation != 0,
    };
    // Dispatch at block boundaries. Each token loop is monomorphized.
    enum Engine<'a> {
        Runs(Predictor<'a>),
        Context(stone::Predictor<'a>, stone::Scratch),
    }
    let mut engine = match flags & !1 {
        0 => {
            if corrections.control()? != 0 {
                return Err(invalid("missing initial prediction run"));
            }
            Engine::Runs(Predictor::new(plain)?)
        }
        stone::TAG if DUAL => {
            corrections.init_state()?;
            Engine::Context(stone::Predictor::new(plain)?, stone::Scratch::new()?)
        }
        _ => return Err(invalid("unknown prediction profile")),
    };
    let mut w = Writer::new(out);
    let n = 7 - prefix.leading_zeros() as u8;
    w.put(u32::from(prefix ^ (1 << n)), n)?;
    let mut pos = 0;
    let mut final_block = false;
    for block in 0..blocks {
        let full = headers.byte()?;
        let recovery = if DUAL { full & stone::RECOVERY } else { 0 };
        let tag = full & !recovery;
        if recovery != 0 && !matches!(tag, 4 | 5) {
            return Err(invalid("invalid recovered tree flags"));
        }
        let op = tag & 7;
        let resume = tag & RESUME != 0;
        let more = tag & MORE != 0;
        final_block = op & 1 != 0 && !more;
        if op > 5
            || tag >= 32
            || (op >> 1 == 0 && (resume || more))
            || (resume && (block != 0 || continuation == 0))
            || ((more || final_block) && block + 1 != blocks)
        {
            return Err(invalid("invalid prediction block"));
        }
        if !resume {
            w.put(u32::from(op), 3)?;
        }
        if op >> 1 == 0 {
            w.pad(headers.byte()?)?;
            let len = u16::from_le_bytes(headers.take(2)?.try_into().unwrap());
            w.put(u32::from(len), 16)?;
            w.put(u32::from(!len), 16)?;
            let end = pos + len as usize;
            w.bytes(
                plain
                    .get(pos..end)
                    .ok_or_else(|| invalid("short stored block"))?,
            )?;
            pos = end;
            if final_block {
                // The parser records the final pad byte even for an already
                // aligned stored block (in which case it must be zero).
                w.pad(headers.byte()?)?;
            }
            continue;
        }
        if recovery != 0 {
            let Engine::Context(pr, scratch) = &mut engine else {
                return Err(invalid("unexpected recovered tree"));
            };
            let sizes = (headers.var()? as usize, headers.var()? as usize);
            pos = match recovery {
                stone::DENSE => corrections.recovered_tree(pr, pos, sizes, &mut w, scratch)?,
                stone::SPARSE => corrections.long_tree(pr, pos, sizes, &mut w, scratch)?,
                _ => return Err(invalid("conflicting recovery modes")),
            };
            if final_block {
                w.pad(headers.byte()?)?;
            }
            continue;
        }
        let dynamic;
        let trees = if op >> 1 == 1 {
            fixed()
        } else {
            dynamic = if resume {
                // Parse the repeated codebook without emitting its bits twice.
                let mut scratch = [0; 512];
                write_dynamic(&mut headers, &mut Writer::new(&mut scratch))?
            } else {
                write_dynamic(&mut headers, &mut w)?
            };
            &dynamic
        };
        let matches = headers.var()?;
        let tail = headers.var()? as usize;
        if matches != 0 {
            let mut storage = None;
            let lengths = block_lengths(&trees.ll, op >> 1 == 1, matches, &mut storage);
            pos = match &mut engine {
                Engine::Runs(pr) => corrections.write_matches(
                    plain,
                    pos,
                    matches,
                    (trees, lengths),
                    &mut w,
                    |d, p| d.next(pr, p),
                )?,
                Engine::Context(pr, _) => corrections.write_matches(
                    plain,
                    pos,
                    matches,
                    (trees, lengths),
                    &mut w,
                    |d, p| d.context_next(pr, p),
                )?,
            };
        }
        if tail > plain.len() - pos {
            return Err(invalid("missing tail literals"));
        }
        write_literals(&mut w, &trees.ll, &plain[pos..pos + tail])?;
        pos += tail;
        if !more {
            trees.ll.write(&mut w, 256)?;
        }
        if final_block {
            w.pad(headers.byte()?)?;
        }
    }
    if pos != plain.len()
        || corrections.hits != 0
        || (matches!(engine, Engine::Context(..)) && corrections.state != stone::INITIAL)
        || [
            headers,
            corrections.ctrl,
            corrections.extra,
            corrections.distances,
            corrections.lengths,
            corrections.alt,
        ]
        .iter()
        .any(|c| !c.0.is_empty())
    {
        return Err(invalid("unused prediction data"));
    }
    if final_block {
        w.finish()
    } else {
        w.finish_fragment()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::DeflateEncoder, Compression};
    use std::io::Write;

    #[test]
    fn batched_links_see_only_the_online_history() {
        // Absolute positions and one insertion at a time provide a reference
        // independent of 16-bit rebasing, the ring sizes and the batch size.
        let mut src = Vec::new();
        let mut seed = 13u32;
        for i in 0..(9 * WINDOW + 3) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            src.push(match (i / 521) % 5 {
                0 => 0,
                1 => (i % 7) as u8,
                2 if i >= WINDOW => src[i - WINDOW],
                _ => (seed >> 24) as u8,
            });
        }
        let word = |pos: usize| {
            let mut bytes = [0; 4];
            let n = (src.len() - pos).min(4);
            bytes[..n].copy_from_slice(&src[pos..pos + n]);
            u32::from_le_bytes(bytes)
        };
        let mut heads = vec![0usize; HEADS];
        let mut pr = Predictor::new(&src).unwrap();
        for pos in 0..src.len() {
            let oldest = pos.saturating_sub(WINDOW);
            let three = Predictor::three(word(pos));
            let four = Predictor::four(word(pos));
            pr.advance(pos);
            let near = if heads[three] > oldest {
                pos + 1 - heads[three]
            } else {
                0
            };
            assert_eq!(pr.last_three(pos), near, "at {pos}");
            assert_eq!(pr.previous(pos).max(oldest), heads[four].max(oldest));
            // Suffix queries must skip newer insertions, even when the
            // suffix falls in the next batch or overlaps the match.
            if pos % 37 == 0 || pos % BATCH == BATCH - 1 {
                for offset in [1, 3, 12, 255] {
                    if pos + offset >= src.len() {
                        break;
                    }
                    let key = Predictor::four(word(pos + offset));
                    let mut link = pr.previous(pos + offset);
                    while link > pos {
                        let prev = pr.previous(link - 1);
                        assert!(prev < link);
                        link = prev;
                    }
                    assert_eq!(link.max(oldest), heads[key].max(oldest));
                }
            }
            heads[three] = pos + 1;
            heads[four] = pos + 1;
            if pos + 1 < src.len() {
                let next = Predictor::four(word(pos + 1));
                assert_eq!(pr.previous(pos + 1).max(oldest), heads[next].max(oldest));
            }
        }
    }

    #[test]
    fn a_long_stored_run_preserves_the_maximum_distance() {
        // The first query can follow multiple stored blocks. Trigger a
        // rebase with the query just behind the next batch boundary.
        let pos = 16 * BATCH - LOOKAHEAD + 1;
        let mut src = vec![0; pos + 258];
        for start in [pos - WINDOW, pos] {
            src[start..start + 4].copy_from_slice(b"DEX!");
        }
        let mut pr = Predictor::new(&src).unwrap();
        pr.advance(pos);
        assert_eq!(pr.last_three(pos), WINDOW);
        let guess = pr.guess(pos, DEPTH, true);
        assert_eq!((guess.len, guess.dist), (258, WINDOW as u16));
    }

    #[test]
    fn collisions_consume_depth_and_equal_lengths_keep_the_newer_match() {
        // A different prefix in the same four-byte bucket consumes one
        // search step. The three-byte fallback is still available.
        let collision = 112_044u32;
        assert_eq!(Predictor::four(0), Predictor::four(collision));
        let mut data = [0xff; 24];
        data[..4].fill(0);
        data[4] = 7;
        data[8..12].copy_from_slice(&collision.to_le_bytes());
        data[16..20].fill(0);
        data[20] = 7;
        data[21] = 1;
        let mut pr = Predictor::new(&data).unwrap();
        pr.advance(16);
        assert_eq!(pr.guess(16, 1, false).len, 3);
        let best = pr.guess(16, 2, false);
        assert_eq!((best.len, best.dist), (5, 16));

        // The prefix and the suffix beyond length four have the same
        // hash. A tie must keep the nearest of the two longer matches.
        let mut pr = Predictor::new(b"aaaaaaZ-aaaaaaY-aaaaX---aaaaaaQ").unwrap();
        pr.advance(24);
        let first = pr.guess(24, 1, false);
        assert_eq!((first.len, first.dist), (4, 8));
        let best = pr.guess(24, DEPTH, false);
        assert_eq!((best.len, best.dist), (6, 16));
    }

    #[test]
    fn lazy_prefix_checks_all_bytes_including_short_overlaps() {
        let src: Vec<_> = (0u8..32)
            .flat_map(|i| {
                let mut bytes = [0; 32];
                bytes[i as usize] = 1;
                bytes
            })
            .chain([0; 33])
            .collect();
        let pr = Predictor::new(&src).unwrap();
        for n in 4..=32 {
            let end = src.len() - n;
            for i in 0..32 {
                assert_eq!(pr.same_prefix(i * 32, end, n), i >= n);
            }
            assert!(pr.same_prefix(end, end - 1, n));
        }
    }

    fn round_trip(raw: &[u8], n: usize, target: usize) -> Vec<u8> {
        let (plain, parts) = expand::<true>(raw, n as u64, target).unwrap();
        let mut orig = vec![0; raw.len()];
        let mut end = 0;
        let mut text_end = 0;
        for piece in &parts {
            assert_eq!(piece.range.start, end);
            assert_eq!(piece.plain.start, text_end);
            end = piece.range.end;
            text_end = piece.plain.end;
        }
        assert_eq!((end, text_end), (raw.len(), n));
        // No worker can rely on another frame having run.
        for p in parts.into_iter().rev() {
            for guide in [&p.corrections, &p.context] {
                let dst = &mut orig[p.range.clone()];
                dst.fill(0xaa);
                replay::<true>(guide, &plain[p.plain.clone()], dst).unwrap();
                assert_eq!(&*dst, &raw[p.range.clone()]);
            }
        }
        assert_eq!(orig, raw);
        plain
    }

    #[test]
    fn original_block_bits_including_nonzero_pad_and_alt_length() {
        assert!(round_trip(&[3, 0xfc], 0, 16384).is_empty());
        let stored = [2, 0xe4, 3, 0, 0xfc, 0xff, b'a', b'b', b'c'];
        assert_eq!(round_trip(&stored, 3, 1024), b"abc");
        let mut w = vec![0; 5];
        let mut bits = Writer::new(&mut w);
        for (v, n) in [(3, 3), (0x8e, 8), (0x23, 8), (31, 5), (0, 5), (0, 7)] {
            bits.put(v, n).unwrap();
        }
        bits.pad(9).unwrap();
        bits.finish().unwrap();
        assert_eq!(round_trip(&w, 259, 4096), vec![65; 259]);
        // Split before the match. The reference must be explicit even though
        // the second decoder cannot see any of the preceding plaintext.
        assert_eq!(round_trip(&w, 259, 1), vec![65; 259]);
    }

    #[test]
    fn block_larger_than_the_fragment_resumes_inside_a_match_run() {
        let plain = b"0123456789abcdef".repeat(78000);
        let mut z = DeflateEncoder::new(Vec::new(), Compression::best());
        z.write_all(&plain).unwrap();
        let raw = z.finish().unwrap();
        assert_eq!(
            raw[0] & 7,
            5,
            "fixture must be a single final dynamic block"
        );
        assert_eq!(round_trip(&raw, plain.len(), 128 << 10), plain);
    }

    #[test]
    fn mixed_match_choices_and_independent_unaligned_fragments() {
        let mut source = Vec::new();
        let mut seed = 7u32;
        for i in 0..180000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            source.push(if i >= 32768 && (i / 257) % 3 == 0 {
                source[i - 32768]
            } else {
                (seed >> 27) as u8
            });
        }
        for level in [0, 1, 5, 9] {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::new(level));
            enc.write_all(&source).unwrap();
            let raw = enc.finish().unwrap();
            assert_eq!(round_trip(&raw, source.len(), 7523), source);
        }
    }

    #[test]
    #[ignore = "uses the same STOREPACK_DEFLATE_DIR as public_deflate_corpus"]
    fn predicted_public_corpus() {
        let root = std::path::PathBuf::from(std::env::var_os("STOREPACK_DEFLATE_DIR").unwrap());
        let apk = std::fs::read(root.join("deflate-corpus.zip")).unwrap();
        let entries = crate::zip::entries(&apk, crate::packet::MAX_OUTPUT, false).unwrap();
        assert_eq!(entries.len(), 74);
        for entry in entries {
            let raw = &apk[entry.range];
            let n = entry.expanded as usize;
            let plain = round_trip(raw, n, 64 << 10);
            let mut decoded = Vec::new();
            std::io::Read::read_to_end(&mut flate2::read::DeflateDecoder::new(raw), &mut decoded)
                .unwrap();
            assert_eq!(plain, decoded);
        }
    }
}

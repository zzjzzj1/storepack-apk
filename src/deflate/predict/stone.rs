//! O3 context-coded corrections. The encoder labels the original match,
//! so decoding needs a deep search only for the chain actions. All other
//! actions identify literals, a nearby link, a rank or an explicit match.
use super::*;
mod model;
mod trees;
use model::features;

pub(super) const TAG: u8 = 82;
pub(super) const INITIAL: u64 = 1 << 32;
pub(super) const DENSE: u8 = 1 << 5;
pub(super) const SPARSE: u8 = 1 << 6;
pub(super) const RECOVERY: u8 = DENSE | SPARSE;
const WORDS: usize = INDEX_WORDS + WINDOW;
pub(super) type Predictor<'a> = MatchIndex<'a, WORDS>;
const DEPTH: usize = 96;
const EXTRA_BASE: usize = 80;
const CAP: usize = 15_872;
const SPARSE_LIMIT: usize = 65_536;
const SHORT_RANKS: usize = 5;
const LONG_RANKS: usize = 160;
const ESCAPE: usize = 15;
const NB: u32 = 8;
const TREE_BYTES: usize = 3 + 19 + 288 + 32;
const _: () = {
    assert!(WORDS * size_of::<u16>() + CAP * size_of::<u32>() + TREE_BYTES <= TABLE_BYTES);
    assert!(SHORT_RANKS + LONG_RANKS <= 256);
};

// Two reusable buffers per decoder. A dense block stores tokens, a sparse
// block stores matches with counts of literal bytes. Both have the same cap.
pub(super) struct Scratch {
    tokens: Vec<u32>,
    tree: Vec<u8>,
}
impl Scratch {
    pub(super) fn new() -> Result<Self> {
        let mut tokens = Vec::new();
        tokens
            .try_reserve_exact(CAP)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        let mut tree = Vec::new();
        tree.try_reserve_exact(TREE_BYTES)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        Ok(Self { tokens, tree })
    }
}

impl MatchIndex<'_, WORDS> {
    // Only invoked for an action requesting a chain search. A first or
    // nearest match was ruled out at encode time. No lazy parse is needed.
    #[inline(always)]
    fn chain(&self, at: usize, depth: usize) -> Token {
        if self.src.len() - at < 4 {
            return Token::default();
        }
        self.find_four(
            at,
            depth,
            (self.src.len() - at).min(258),
            self.full_word(at),
            at.saturating_sub(WINDOW),
        )
    }
}
#[inline(always)]
fn view(pr: &Predictor<'_>, pos: usize, d: usize) -> usize {
    if d == 0 || d > pos.min(WINDOW) {
        return 0;
    }
    let max = pr.src.len() - pos;
    if max >= 8 {
        let a = u64::from_le_bytes(pr.src[pos..pos + 8].try_into().unwrap());
        let b = u64::from_le_bytes(pr.src[pos - d..pos - d + 8].try_into().unwrap());
        ((a ^ b).trailing_zeros() / 8) as usize
    } else {
        pr.length(pos, d)
    }
}

#[inline(always)]
fn count_bin(v: usize) -> usize {
    if v <= 11 {
        v - 1
    } else {
        11 + (v.ilog2() as usize - 3).min(4)
    }
}
#[inline(always)]
fn rank_context(pr: &Predictor<'_>, pos: usize) -> usize {
    let a = view(pr, pos, pr.last_three(pos));
    let b = view(pr, pos, pos + 1 - pr.previous(pos));
    EXTRA_BASE
        + 48
        + usize::from(a >= 3)
        + usize::from(a >= 4)
        + 3 * (usize::from(b >= 4) + usize::from(b >= 8))
}
#[inline(always)]
fn length_context(symbol: u8, m: usize) -> usize {
    EXTRA_BASE
        + 16 * match symbol {
            3 => 0,
            5 => 1,
            7 => 2,
            _ => unreachable!(),
        }
        + count_bin(m)
}
#[inline(always)]
fn enqueue(q: &mut Vec<(u8, u8)>, left: &mut Vec<u8>, model: usize, v: usize) {
    q.push((model as u8, v.min(14) as u8));
    if v >= 14 {
        left.push((v - 14) as u8);
    }
}
#[inline(always)]
fn enqueue_len(q: &mut Vec<(u8, u8)>, left: &mut Vec<u8>, symbol: u8, span: usize, v: usize) {
    let m = span - 3 - if symbol == 3 { 4 } else { 2 };
    if m != 0 {
        // Rank short cuts and short final lengths next to each other.
        let end_rank = (2 * v).min(2 * (m - v) + 1);
        enqueue(q, left, length_context(symbol, m), end_rank);
    }
}

pub(super) fn encode(plain: &[u8], decisions: &[Decision], f: &Fragment) -> Result<Vec<u8>> {
    let mut pr = Predictor::new(plain)?;
    let [mut ctrl, mut extra, mut distances, mut lengths, mut alt] =
        std::array::from_fn(|_| Vec::<u8>::new());
    // If no active three-byte hash head exists, no in-piece match can
    // exist either. A continuation may still refer to the previous piece.
    // Actions 1..3,11,12 use the nearest triple. 4,5,13 use the first
    // four-byte link. 6,7,14 use the bounded chain. Actions 8..10 store
    // a rank, a distance or a full pair. 0 is literal, 15 is the escape.
    let mut events = Vec::<(u8, u8)>::new();
    'token: for &Decision {
        at,
        run,
        token,
        alt: variant,
    } in decisions
    {
        let pos = at as usize;
        for p in pos - run as usize..pos {
            pr.advance(p);
            if pr.last_three(p) == 0 && (!f.continuation || p >= WINDOW) {
                continue;
            }
            events.push((features(&pr, p) as u8, 0));
        }
        pr.advance(pos);
        if token.len == 258 {
            alt.push(u8::from(variant));
        }
        let key = features(&pr, pos) as u8;
        let d = token.dist as usize;
        if d <= pos {
            let diff = pr.length(pos, d) - token.len as usize;
            let first = pr.last_three(pos);
            let action = if d == first {
                Some(match diff {
                    0 => 1,
                    1 => 2,
                    2 => 11,
                    3 => 12,
                    _ => 3,
                })
            } else if d == pos + 1 - pr.previous(pos) {
                Some(match diff {
                    0 => 4,
                    1 => 13,
                    _ => 5,
                })
            } else if d == pr.chain(pos, DEPTH).dist as usize {
                Some(match diff {
                    0 => 6,
                    1 => 14,
                    _ => 7,
                })
            } else {
                None
            };
            if let Some(sym) = action {
                events.push((key, sym));
                if matches!(sym, 3 | 5 | 7) {
                    let v = diff - if sym == 3 { 4 } else { 2 };
                    enqueue_len(&mut events, &mut lengths, sym, token.len as usize + diff, v);
                }
                continue;
            }
            if diff == 0 {
                let mut cur = pos;
                let dest = pos - d;
                for k in 0..=SHORT_RANKS {
                    if cur + NEAR_RING < pr.inserted {
                        break;
                    }
                    let hit = pr.last_three(cur);
                    if hit == 0 || hit > cur - dest {
                        break;
                    }
                    cur -= hit;
                    if k > 0 && cur == dest {
                        events.push((key, 8));
                        enqueue(&mut events, &mut distances, rank_context(&pr, pos), k - 1);
                        continue 'token;
                    }
                    if cur == dest {
                        break;
                    }
                }
                let mut link = pr.previous(pos);
                for k in 0..LONG_RANKS {
                    if link <= dest {
                        break;
                    }
                    if pos + 1 - link == d {
                        events.push((key, 8));
                        enqueue(
                            &mut events,
                            &mut distances,
                            rank_context(&pr, pos),
                            k + SHORT_RANKS,
                        );
                        continue 'token;
                    }
                    link = pr.previous(link - 1);
                }
                distances.extend(token.dist.to_le_bytes());
                events.push((key, 9));
                continue;
            }
        }
        events.push((key, 10));
        lengths.push((token.len - 3) as u8);
        distances.extend(token.dist.to_le_bytes());
    }
    // rANS pushes actions in reverse. Restore reads the actions forward,
    // deriving each model index from the same bounded plaintext context.
    let mut state = INITIAL;
    let mut words = Vec::<u32>::new();
    for &(key, sym) in events.iter().rev() {
        let (frequency, start) = model::encode(key as usize, sym, &mut extra);
        if frequency == 0 {
            return Err(invalid("invalid prediction frequency"));
        }
        if state >= frequency << (64 - NB) {
            words.push(state as u32);
            state >>= 32;
        }
        state = ((state / frequency) << NB) + start + state % frequency;
    }
    extra.reverse();
    ctrl.extend_from_slice(&state.to_le_bytes());
    for &v in words.iter().rev() {
        ctrl.extend_from_slice(&v.to_le_bytes());
    }
    let mut body = vec![f.prefix, TAG | u8::from(f.continuation)];
    var(&mut body, f.blocks);
    put_lanes(
        &mut body,
        &[
            &trees::compact(plain, decisions, f)?,
            &ctrl,
            &extra,
            &distances,
            &lengths,
            &alt,
        ],
    );
    Ok(body)
}

impl Decisions<'_> {
    pub(super) fn init_state(&mut self) -> Result<()> {
        self.state = u64::from_le_bytes(self.ctrl.take(8)?.try_into().unwrap());
        if self.state < INITIAL {
            return Err(invalid("invalid entropy state"));
        }
        Ok(())
    }
    #[inline(always)]
    fn symbol(&mut self, key: usize) -> Result<u8> {
        let x = self.state;
        let slot = x & ((1 << NB) - 1);
        let entry = model::decode(key, slot as usize);
        let freq = entry >> 16;
        let mut next = (x >> NB) * (freq as u64) + (((entry >> 4) & 4095) as u64);
        if next < INITIAL {
            next = (next << 32) + self.ctrl.u32()? as u64;
        }
        self.state = next;
        let s = (entry & 15) as u8;
        if s as usize == ESCAPE {
            let rare = self.extra.byte()?;
            if rare as usize >= ESCAPE {
                return Err(invalid("invalid escaped action"));
            }
            return Ok(rare);
        }
        Ok(s)
    }
    #[inline(never)]
    fn hint(&mut self, pr: &Predictor<'_>, pos: usize) -> Result<usize> {
        let a = self.symbol(rank_context(pr, pos))?;
        let step = if a == 14 {
            14 + self.distances.byte()? as usize
        } else {
            a as usize
        };
        if step < SHORT_RANKS {
            let mut cur = pos;
            for _ in 0..step + 2 {
                if cur + NEAR_RING < pr.inserted {
                    return Err(invalid("old short hint"));
                }
                let d = pr.last_three(cur);
                if d == 0 || d > cur || pos - cur + d > WINDOW {
                    return Err(invalid("invalid short rank"));
                }
                cur -= d;
            }
            return Ok(pos - cur);
        }
        if step < SHORT_RANKS + LONG_RANKS {
            let mut link = pr.previous(pos);
            let cutoff = pos.saturating_sub(WINDOW);
            for _ in SHORT_RANKS..step {
                if link <= cutoff {
                    return Err(invalid("bad rank"));
                }
                link = pr.previous(link - 1);
            }
            if link <= cutoff {
                return Err(invalid("bad rank distance"));
            }
            return Ok(pos + 1 - link);
        }
        Err(invalid("unknown hint"))
    }
    #[inline(always)]
    pub(super) fn context_next(&mut self, pr: &mut Predictor<'_>, pos: usize) -> Result<Token> {
        pr.advance(pos);
        let near = pr.last_three(pos);
        if near == 0 && (!self.continuation || pos >= WINDOW) {
            return Ok(Token::default());
        }
        let sym = self.symbol(features(pr, pos))?;
        if sym == 0 {
            return Ok(Token::default());
        }
        if sym == 1 {
            if near == 0 {
                return Err(invalid("bad near"));
            }
            let n = pr.length(pos, near);
            if n < 3 {
                return Err(invalid("bad near length"));
            }
            return Ok(Token {
                dist: near as u16,
                len: n as u16,
            });
        }
        let mut exact = 0;
        let (d, cut) = match sym {
            2 => (near, 1),
            3 => (near, 4),
            11 | 12 => (near, (sym - 9) as usize),
            4 | 5 | 13 => (
                pos + 1 - pr.previous(pos),
                if sym == 4 {
                    0
                } else if sym == 13 {
                    1
                } else {
                    2
                },
            ),
            6 | 7 | 14 => {
                if pr.src.len() - pos < 4 {
                    return Err(invalid("bad search position"));
                }
                let b = pr.chain(pos, DEPTH);
                if b.len >= 4 {
                    exact = b.len as usize;
                }
                (
                    b.dist as usize,
                    if sym == 6 {
                        0
                    } else if sym == 14 {
                        1
                    } else {
                        2
                    },
                )
            }
            8 => (self.hint(pr, pos)?, 0),
            9 | 10 => {
                let d = u16::from_le_bytes(self.distances.take(2)?.try_into().unwrap()) as usize;
                if sym == 10 {
                    exact = 3 + self.lengths.byte()? as usize;
                }
                (d, 0)
            }
            _ => return Err(invalid("invalid explicit decision")),
        };
        if d == 0 || d > WINDOW || (d > pos && (sym != 10 || !self.continuation)) {
            return Err(invalid("invalid context distance"));
        }
        let n = if exact > 0 { exact } else { pr.length(pos, d) };
        let cut = if matches!(sym, 3 | 5 | 7) {
            let m = n
                .checked_sub(3 + cut)
                .ok_or_else(|| invalid("short residual"))?;
            let v = if m == 0 {
                0
            } else {
                let h = self.symbol(length_context(sym, m))?;
                let r = if h == 14 {
                    14 + self.lengths.byte()? as usize
                } else {
                    h as usize
                };
                if r > m {
                    return Err(invalid("invalid length rank"));
                }
                if r & 1 == 0 {
                    r >> 1
                } else {
                    m - (r >> 1)
                }
            };
            cut + v
        } else {
            cut
        };
        let len = n.saturating_sub(cut);
        if !(3..=258).contains(&len) || len > pr.src.len() - pos {
            return Err(invalid("bad context length"));
        }
        Ok(Token {
            dist: d as u16,
            len: len as u16,
        })
    }

    #[inline(never)]
    pub(super) fn recovered_tree(
        &mut self,
        pr: &mut Predictor<'_>,
        mut pos: usize,
        (mut count, tail): (usize, usize),
        w: &mut Writer<'_>,
        Scratch { tokens, tree }: &mut Scratch,
    ) -> Result<usize> {
        use crate::deflate::{distance_parts, LENGTH_CODES};
        let mut histogram = trees::Histogram::empty();
        let plain = pr.src;
        tokens.clear();
        if count > CAP || tail > CAP - count {
            return Err(invalid("invalid tree counts"));
        }
        while count != 0 {
            if pos >= plain.len() || tokens.len() >= CAP - tail {
                return Err(invalid("excessive tree tokens"));
            }
            let t = self.context_next(pr, pos)?;
            if t.dist == 0 {
                let b = plain[pos];
                histogram.ll[b as usize] += 1;
                tokens.push((b as u32) | (31 << 10));
                pos += 1;
            } else {
                let variant = if t.len == 258 { self.alt.byte()? } else { 0 };
                if variant > 1 {
                    return Err(invalid("wrong length variant"));
                }
                let index = (t.len - 3) as usize + variant as usize;
                let d = (t.dist - 1) as u32;
                histogram.ll[LENGTH_CODES[index].symbol as usize] += 1;
                let (sym, bits, extra) = distance_parts(d);
                histogram.dd[sym] += 1;
                tokens.push(
                    (256 + index as u32)
                        | ((sym as u32) << 10)
                        | ((bits as u32) << 15)
                        | (extra << 19),
                );
                pos += t.len as usize;
                count -= 1;
            }
        }
        if pos > plain.len() || tail > plain.len() - pos {
            return Err(invalid("short tree tail"));
        }
        for &b in &plain[pos..pos + tail] {
            histogram.ll[b as usize] += 1;
        }
        histogram.ll[256] += 1;
        histogram.count = tokens.len() + tail;
        let trees = trees::emit::<64>(&histogram, trees::default_width(histogram.count), tree, w)?;
        // A synthetic zero-width distance unifies literal and match writes.
        use crate::deflate::encode_length;
        let mut words = [0u32; 513];
        for (v, c) in words.iter_mut().zip(trees.ll.0.iter()).take(256) {
            *v = (u32::from(c.bits) << 8) | u32::from(c.len);
        }
        for (v, c) in words[256..].iter_mut().zip(LENGTH_CODES.iter()) {
            *v = encode_length(&trees.ll, *c).0;
        }
        for &token in tokens.iter() {
            let head = words[(token & 1023) as usize];
            let tail = trees.dd.0[(token as usize >> 10) & 31];
            let len = head as u8;
            let bits = (head >> 8) as u64
                | (((tail.bits as u64) | (((token >> 19) as u64) << tail.len)) << len);
            w.put_short(bits, len + tail.len + ((token >> 15) & 15) as u8)?;
        }
        write_literals(w, &trees.ll, &plain[pos..pos + tail])?;
        trees.ll.write(w, 256)?;
        Ok(pos + tail)
    }

    // For long blocks store the number of preceding literals and the
    // match in one word. A count of 255 denotes an all-literal continuation.
    #[inline(never)]
    pub(super) fn long_tree(
        &mut self,
        pr: &mut Predictor<'_>,
        mut pos: usize,
        (mut count, tail): (usize, usize),
        w: &mut Writer<'_>,
        Scratch { tokens, tree }: &mut Scratch,
    ) -> Result<usize> {
        use crate::deflate::{distance_parts, LENGTH_CODES};
        let mut histogram = trees::Histogram::empty();
        let plain = pr.src;
        let nmatch = count;
        let mut run = 0u32;
        let start = pos;
        let mut used = tail;
        tokens.clear();
        if count > CAP || tail > SPARSE_LIMIT.saturating_sub(count) {
            return Err(invalid("invalid tree counts"));
        }
        while count != 0 {
            if pos >= plain.len() || tokens.len() >= CAP || used >= SPARSE_LIMIT {
                return Err(invalid("excessive tree tokens"));
            }
            used += 1;
            let t = self.context_next(pr, pos)?;
            if t.dist == 0 {
                let b = plain[pos];
                histogram.ll[b as usize] += 1;
                run += 1;
                if run == 255 {
                    tokens.push(255 << 24);
                    run = 0;
                }
                pos += 1;
            } else {
                let variant = if t.len == 258 { self.alt.byte()? } else { 0 };
                if variant > 1 {
                    return Err(invalid("wrong length variant"));
                }
                let index = (t.len - 3) as usize + variant as usize;
                let d = (t.dist - 1) as u32;
                histogram.ll[LENGTH_CODES[index].symbol as usize] += 1;
                histogram.dd[distance_parts(d).0] += 1;
                tokens.push((run << 24) | (d << 9) | index as u32);
                run = 0;
                pos += t.len as usize;
                count -= 1;
            }
        }
        if pos > plain.len() || tail > plain.len() - pos {
            return Err(invalid("short tree tail"));
        }
        for &b in &plain[pos..pos + tail] {
            histogram.ll[b as usize] += 1;
        }
        histogram.ll[256] += 1;
        histogram.count = used;
        let trees = trees::emit::<64>(&histogram, trees::default_width(histogram.count), tree, w)?;
        let mut slot = None;
        let lengths = block_lengths(&trees.ll, false, nmatch as u32, &mut slot);
        let mut p = start;
        for &token in tokens.iter() {
            let n = (token >> 24) as usize;
            write_literals(w, &trees.ll, &plain[p..p + n])?;
            p += n;
            if n == 255 {
                continue;
            }
            let index = (token & 511) as usize;
            let length = match_length(&trees.ll, lengths, index);
            let (word, bits) = match_bits(&trees, length, (token >> 9) & 32767)?;
            w.put_short(word, bits)?;
            p += 3 + index.min(255);
        }
        if p != pos {
            return Err(invalid("wrong recovered match bytes"));
        }
        write_literals(w, &trees.ll, &plain[pos..pos + tail])?;
        trees.ll.write(w, 256)?;
        Ok(pos + tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deflate::{encode_length, Columns, LENGTH_CODES};
    use std::io::Read;

    // A complete dynamic block with a long literal run, one length-258 match
    // using symbol 284, and three trailing literals. The source is written
    // with an explicit table, independently of the two recovery loops.
    fn block(tokens: usize) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let run = tokens - 4;
        let mut seed = 5u32;
        let mut plain: Vec<u8> = (0..run)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
            .collect();
        plain.resize(run + 258, plain[run - 1]);
        plain.extend_from_slice(b"end");
        let decisions = [Decision {
            at: run as u32,
            run: run as u32,
            token: Token { dist: 1, len: 258 },
            alt: true,
        }];
        let mut histogram = trees::Histogram::empty();
        histogram.observe(&plain, 0, &decisions, 3);
        let mut table = Vec::new();
        trees::build(&histogram, trees::default_width(tokens), &mut table);
        let mut raw = vec![0; 2 * plain.len() + 1024];
        let mut w = Writer::new(&mut raw);
        w.put(5, 3).unwrap();
        let codes = write_dynamic(&mut Cursor(&table), &mut w).unwrap();
        write_literals(&mut w, &codes.ll, &plain[..run]).unwrap();
        let l = encode_length(&codes.ll, LENGTH_CODES[256]);
        let (bits, n) = match_bits(&codes, l, 0).unwrap();
        w.put_short(bits, n).unwrap();
        write_literals(&mut w, &codes.ll, b"end").unwrap();
        codes.ll.write(&mut w, 256).unwrap();
        w.pad(0).unwrap();
        w.bytes(&[]).unwrap();
        let mut reader = flate2::read::DeflateDecoder::new(raw.as_slice());
        let mut inflated = Vec::new();
        reader.read_to_end(&mut inflated).unwrap();
        assert_eq!(inflated, plain);
        raw.truncate(reader.total_in() as usize);
        let mut headers = vec![5];
        headers.extend(table);
        headers.extend([1, 3, 0]);
        let fragment = Fragment {
            range: 0..raw.len(),
            columns: Columns {
                headers,
                ..Columns::default()
            },
            blocks: 1,
            prefix: 1,
            phase: 0,
            continuation: false,
            whole: true,
        };
        let guide = encode(&plain, &decisions, &fragment).unwrap();
        (raw, plain, guide)
    }

    #[test]
    fn exact_dynamic_tables_and_bounded_recovery() {
        for (count, mode) in [
            (300, DENSE),
            (CAP, DENSE),
            (CAP + 1, SPARSE),
            (SPARSE_LIMIT, SPARSE),
            (SPARSE_LIMIT + 1, 0),
        ] {
            let (raw, plain, guide) = block(count);
            let mut c = Cursor(&guide[2..]);
            assert_eq!(c.var().unwrap(), 1);
            let [headers, _, _, _, _, _] = lanes(&mut c).unwrap();
            assert_eq!(headers.0[0], 5 | mode, "token count {count}");
            let mut dst = vec![0; raw.len()];
            assert!(replay::<false>(&guide, &plain, &mut dst).is_err());
            replay::<true>(&guide, &plain, &mut dst).unwrap();
            assert_eq!(dst, raw);
        }
    }

    #[test]
    fn reject_bad_profile_state_flags_and_trailing_data() {
        let (raw, plain, mut guide) = block(300);
        let mut dst = vec![0; raw.len()];
        for end in 0..guide.len() {
            assert!(replay::<true>(&guide[..end], &plain, &mut dst).is_err());
        }
        let mut c = Cursor(&guide[2..]);
        c.var().unwrap();
        let [headers, ctrl, _, _, _, _] = lanes(&mut c).unwrap();
        let header = guide.len() - headers.0.len() - ctrl.0.len();
        let start = guide.as_ptr() as usize;
        let flag = headers.0.as_ptr() as usize - start;
        let state = ctrl.0.as_ptr() as usize - start;
        assert!(flag <= header);
        for (i, value) in [
            (1, TAG + 2),
            (flag, 5 | RECOVERY),
            (flag, 3 | DENSE),
            (flag, 5 | DENSE | RESUME),
        ] {
            let mut bad = guide.clone();
            bad[i] = value;
            assert!(replay::<true>(&bad, &plain, &mut dst).is_err());
        }
        let mut bad = guide.clone();
        bad[state..state + 8].fill(0);
        assert!(replay::<true>(&bad, &plain, &mut dst).is_err());
        guide.push(0);
        assert!(replay::<true>(&guide, &plain, &mut dst).is_err());
    }
}

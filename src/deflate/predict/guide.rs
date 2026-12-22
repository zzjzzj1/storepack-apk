//! Describe a DEFLATE parse with conditional events. The decoder knows
//! the uncompressed bytes, so it can classify a position before taking
//! any action. A literal or a short copy needs no long-match search.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum Profile {
    Fast,
    Deep,
}
impl Profile {
    fn depth(self) -> usize {
        match self {
            Self::Fast => 4,
            Self::Deep => 64,
        }
    }
    pub(super) fn is_deep(self) -> bool {
        matches!(self, Self::Deep)
    }
    pub(super) fn parse<const DUAL: bool>(tag: u8) -> Result<Self> {
        match tag {
            0xa0 => Ok(Self::Fast),
            0xa2 if DUAL => Ok(Self::Deep),
            _ => Err(invalid("unknown prediction profile")),
        }
    }
}

// Actions 5..=13 are zero-based ordinals in the four-byte history.
// Larger ordinals (14) and explicit distances (15) use the side lane.
const LITERAL: usize = 0;
const BEST: usize = 1;
const SHORT: usize = 2;
const CUT: usize = 3;
const SECOND: usize = 4;
const LINKS: usize = 5;
const OVERFLOW: usize = 14;
const PAIR: usize = 15;

#[inline(always)]
fn row(ch: &Chain<'_>, at: usize, head: usize, near: usize) -> usize {
    let (len, m) = ch.hints(at, near, head);
    let age = usize::from(near > 32) + usize::from(near > 1024) + usize::from(near > 4096);
    let a = ch.look(at + 1);

    // 240 selector rows: 3 short classes x 4 ages x 5 long classes
    // x 4 overlap classes. The next sample only selects a probability
    // distribution. Neither sample chooses the actual token.
    const GROUP: [u8; 81] = {
        let mut out = [0; 81];
        let mut i: usize = 0;
        while i < 81 {
            let m = i / 9;
            let a = i % 9;
            let s = if m > 4 { m } else { 4 };
            let overlap = (a >= 4) as u8 + (a > s) as u8 + (a > s + 1) as u8;
            let span = (m >= 4) as u8 + (m >= 5) as u8 + (m >= 6) as u8 + (m >= 8) as u8;
            out[i] = 12 * (span + 5 * overlap);
            i += 1;
        }
        out
    };
    len + 3 * age + GROUP[m * 9 + a] as usize
}

#[inline(always)]
fn extent_row(n: usize, sel: usize) -> usize {
    240 + 8 * usize::from(sel == CUT) + (n - 4).min(7)
}

// Every local copy must share at least its first three bytes. A
// continuation may also refer to bytes outside this piece, so it must
// still signal the choice until those bytes have left the window.
#[inline(always)]
fn implicit_literal(near: usize, at: usize, continuation: bool) -> bool {
    near == 0 && (!continuation || at >= WINDOW)
}

pub(super) fn encode(
    plain: &[u8],
    decisions: &[Decision],
    f: &Fragment,
    profile: Profile,
) -> Result<Vec<u8>> {
    let mut chain = Chain::new(plain)?;
    let mut events = entropy::Events::default();
    let mut positions = Vec::<u8>::new();
    let mut lengths = Vec::new();
    let mut alt = Vec::new();
    for &Decision {
        at,
        run,
        token,
        alt: variant,
    } in decisions
    {
        let p = at as usize;
        for at in p - run as usize..p {
            let head = chain.first(at);
            let near = chain.near(at);
            if implicit_literal(near, at, f.continuation) {
                continue;
            }
            events.emit(row(&chain, at, head, near), LITERAL);
        }
        if token.len == 258 {
            alt.push(u8::from(variant));
        }
        let head = chain.first(p);
        let near = chain.near(p);
        let context = row(&chain, p, head, near);
        let d = token.dist as usize;
        let len = token.len as usize;
        if len == 3 && d == near {
            events.emit(context, SHORT);
            continue;
        }
        if len == 3 && d == chain.other(p) {
            events.emit(context, SECOND);
            continue;
        }
        let predicted = chain.best(p, head, profile.depth());
        if predicted == (d, len) {
            events.emit(context, BEST);
            continue;
        }
        let selector = if predicted.0 == d {
            CUT
        } else if let Some(rank) = chain.index_of(p, head, d) {
            if rank + LINKS >= OVERFLOW {
                positions.push(rank as u8);
                OVERFLOW
            } else {
                rank + LINKS
            }
        } else {
            PAIR
        };
        events.emit(context, selector);
        if selector == PAIR {
            positions.extend(token.dist.to_le_bytes());
            lengths.push((len - 3) as u8);
        } else {
            let n = chain.length(p, d);
            if n > 3 {
                // Enumerate n, 3, n-1, 4, ... until the endpoints meet.
                let v = ((n - len) * 2).min((len - 3) * 2 + 1);
                events.emit(extent_row(n, selector), v.min(15));
                if v >= 15 {
                    lengths.push(v as u8);
                }
            }
        }
    }
    let (counts, stream) = events.finish();
    let tag = if profile.is_deep() { 0xa2 } else { 0xa0 };
    let mut guide = vec![f.prefix, tag | u8::from(f.continuation)];
    var(&mut guide, f.blocks);
    let compact;
    let headers = if profile.is_deep() {
        compact = trees::compact(plain, decisions, f)?;
        &compact
    } else {
        &f.columns.headers
    };
    put_lanes(
        &mut guide,
        &[headers, &stream, &counts, &positions, &lengths, &alt],
    );
    Ok(guide)
}

pub(super) struct Decisions<'a> {
    pub(super) decoder: entropy::Decoder<'a>,
    pub(super) distances: Cursor<'a>,
    pub(super) lengths: Cursor<'a>,
    pub(super) alt: Cursor<'a>,
    pub(super) profile: Profile,
    pub(super) continuation: bool,
}

impl Decisions<'_> {
    #[inline(always)]
    pub(super) fn next(&mut self, chain: &mut Chain<'_>, p: usize) -> Result<Token> {
        let head = chain.first(p);
        let near = chain.near(p);
        if implicit_literal(near, p, self.continuation) {
            return Ok(Token::default());
        }
        let context = row(chain, p, head, near);
        let selector = self.decoder.read(context)?;
        let (d, n) = match selector {
            LITERAL => return Ok(Token::default()),
            SHORT | SECOND => {
                let near = if selector == SHORT {
                    near
                } else {
                    chain.other(p)
                };
                if near == 0 || chain.sample(p, near) < 3 {
                    return Err(invalid("invalid short match"));
                }
                return Ok(Token {
                    len: 3,
                    dist: near as u16,
                });
            }
            BEST | CUT => {
                let (d, n) = chain.best(p, head, self.profile.depth());
                if d == 0 {
                    return Err(invalid("no long match"));
                }
                if selector == BEST {
                    return Ok(Token {
                        len: n as u16,
                        dist: d as u16,
                    });
                }
                (d, n)
            }
            PAIR => {
                let d = u16::from_le_bytes(self.distances.take(2)?.try_into().unwrap()) as usize;
                let n = 3 + self.lengths.byte()? as usize;
                if d == 0 || d > WINDOW || (d > p && !self.continuation) || n > chain.src.len() - p
                {
                    return Err(invalid("invalid explicit match"));
                }
                return Ok(Token {
                    len: n as u16,
                    dist: d as u16,
                });
            }
            _ => {
                let rank = if selector == OVERFLOW {
                    let rank = self.distances.byte()? as usize;
                    if rank < OVERFLOW - LINKS {
                        return Err(invalid("noncanonical link ordinal"));
                    }
                    rank
                } else {
                    selector - LINKS
                };
                let d = chain.lookup(p, head, rank)?;
                (d, chain.length(p, d))
            }
        };
        if n < 3 || d == 0 {
            return Err(invalid("invalid match reference"));
        }
        let len = if n == 3 {
            3
        } else {
            let v = self.decoder.read(extent_row(n, selector))?;
            let v = if v == 15 {
                let spill = self.lengths.byte()? as usize;
                if spill < 15 {
                    return Err(invalid("noncanonical match extent"));
                }
                spill
            } else {
                v
            };
            if v > n - 3 {
                return Err(invalid("invalid match extent"));
            }
            if v & 1 == 0 {
                n - v / 2
            } else {
                3 + v / 2
            }
        };
        Ok(Token {
            len: len as u16,
            dist: d as u16,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deflate::Columns;
    use std::io::Read;

    // A legal but deliberately non-greedy fixed tree. It uses every
    // distance, every length, both 258 encodings, and overlapping copies.
    // Write its wire image directly, without calling the predictor.
    #[test]
    fn all_distances_extents_and_length_variants_round_trip() {
        let mut decisions = Vec::new();
        let mut raw = vec![0; WINDOW * 8];
        let mut w = Writer::new(&mut raw);
        w.put(3, 3).unwrap();
        let trees = fixed();
        let mut p = WINDOW;
        let mut table = None;
        let lengths = block_lengths(&trees.ll, true, WINDOW as u32, &mut table);
        write_literals(&mut w, &trees.ll, &vec![b'a'; WINDOW]).unwrap();
        for d in 1..=WINDOW {
            let len = 3 + (d - 1) % 256;
            let alt = len == 258 && (d / 256) & 1 != 0;
            let len_code = match_length(&trees.ll, lengths, len - 3 + usize::from(alt));
            let (bits, width) = match_bits(trees, len_code, (d - 1) as u32).unwrap();
            w.put_short(bits, width).unwrap();
            decisions.push(Decision {
                at: p as u32,
                run: if d == 1 { WINDOW as u32 } else { 0 },
                token: Token {
                    len: len as u16,
                    dist: d as u16,
                },
                alt,
            });
            p += len;
        }
        trees.ll.write(&mut w, 256).unwrap();
        w.pad(0).unwrap();
        w.bytes(&[]).unwrap();
        let mut decoded = Vec::new();
        let mut reader = flate2::read::DeflateDecoder::new(raw.as_slice());
        reader.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded.len(), p);
        assert!(decoded.iter().all(|b| *b == b'a'));
        raw.truncate(reader.total_in() as usize);
        let mut headers = vec![3];
        var(&mut headers, WINDOW as u32);
        headers.extend([0, 0]);
        let f = Fragment {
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
        for profile in [Profile::Fast, Profile::Deep] {
            let g = encode(&decoded, &decisions, &f, profile).unwrap();
            let mut restored = vec![0x90; raw.len()];
            if profile.is_deep() {
                replay::<true>(&g, &decoded, &mut restored).unwrap();
            } else {
                replay::<false>(&g, &decoded, &mut restored).unwrap();
            }
            assert_eq!(restored, raw);
        }
    }

    #[test]
    fn profile_gate_and_empty_terminal_state_are_strict() {
        let mut body = vec![1, 0, 1];
        let state = (1u64 << 32).to_le_bytes();
        put_lanes(&mut body, &[&[3, 0, 0, 0], &state, &[], &[], &[], &[]]);
        for tag in (0..=u8::MAX).step_by(2) {
            body[1] = tag;
            let mut dst = [0; 2];
            assert_eq!(replay::<false>(&body, &[], &mut dst).is_ok(), tag == 0xa0);
            assert_eq!(
                replay::<true>(&body, &[], &mut dst).is_ok(),
                matches!(tag, 0xa0 | 0xa2)
            );
        }
    }
}

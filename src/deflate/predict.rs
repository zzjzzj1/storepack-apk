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

mod chain;
mod entropy;
mod guide;
mod recovery;
mod trees;
use chain::Chain;
use guide::{Decisions, Profile};
use recovery::{CAP, DENSE, RECOVERY, SPARSE, SPARSE_LIMIT, TREE_BYTES};

// Upper bits of the internal block descriptor. The low three bits are the
// original DEFLATE BFINAL/BTYPE. These flags never enter the output stream.
pub(super) const RESUME: u8 = 8;
pub(super) const MORE: u8 = 16;
const WINDOW: usize = 1 << 15;

pub(crate) const TABLE_BYTES: usize = 512 << 10;
const _: () =
    assert!(chain::BYTES + entropy::BYTES + CAP * size_of::<u32>() + TREE_BYTES <= TABLE_BYTES);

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
        let corrections =
            guide::encode(&trace.plain[plain.clone()], &decisions, &f, Profile::Fast)?;
        let context = if DUAL {
            guide::encode(&trace.plain[plain.clone()], &decisions, &f, Profile::Deep)?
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

impl Decisions<'_> {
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
        chain: &mut Chain<'_>,
    ) -> Result<usize> {
        while matches > 0 {
            if pos >= plain.len() {
                return Err(invalid("missing predicted match"));
            }
            let t = self.next(chain, pos)?;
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
    let profile = Profile::parse::<DUAL>(flags & !1)?;
    let [mut headers, stream, counts, distances, lengths, alt] = lanes(&mut body)?;
    finish(&[body])?;
    let mut corrections = Decisions {
        decoder: entropy::Decoder::open(counts, stream)?,
        distances,
        lengths,
        alt,
        profile,
        continuation: continuation != 0,
    };
    let mut pr = Chain::new(plain)?;
    let mut scratch = if profile.is_deep() {
        Some(recovery::Scratch::new()?)
    } else {
        None
    };
    let mut w = Writer::new(out);
    let n = 7 - prefix.leading_zeros() as u8;
    w.put(u32::from(prefix ^ (1 << n)), n)?;
    let mut pos = 0;
    let mut final_block = false;
    for block in 0..blocks {
        let full = headers.byte()?;
        let recovery = if profile.is_deep() {
            full & RECOVERY
        } else {
            0
        };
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
            let Some(scratch) = &mut scratch else {
                return Err(invalid("unexpected recovered tree"));
            };
            let sizes = (headers.var()? as usize, headers.var()? as usize);
            pos = match recovery {
                DENSE => corrections.recovered_tree(&mut pr, pos, sizes, &mut w, scratch)?,
                SPARSE => corrections.long_tree(&mut pr, pos, sizes, &mut w, scratch)?,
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
            pos = corrections.write_matches(
                plain,
                pos,
                matches,
                (trees, lengths),
                &mut w,
                &mut pr,
            )?;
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
    corrections.decoder.finish()?;
    finish(&[
        headers,
        corrections.distances,
        corrections.lengths,
        corrections.alt,
    ])?;
    if pos != plain.len() {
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

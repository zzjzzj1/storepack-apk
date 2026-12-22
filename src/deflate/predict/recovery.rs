//! Replay dynamic codebooks only when the exact original header is reproducible.
use super::*;
pub(super) const DENSE: u8 = 1 << 5;
pub(super) const SPARSE: u8 = 1 << 6;
pub(super) const RECOVERY: u8 = DENSE | SPARSE;
pub(super) const CAP: usize = 15_872;
pub(super) const SPARSE_LIMIT: usize = 65_536;
pub(super) const TREE_BYTES: usize = 3 + 19 + 288 + 32;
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

impl Decisions<'_> {
    #[inline(never)]
    pub(super) fn recovered_tree(
        &mut self,
        pr: &mut Chain<'_>,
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
            let t = self.next(pr, pos)?;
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
        pr: &mut Chain<'_>,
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
            let t = self.next(pr, pos)?;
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
        let guide = guide::encode(&plain, &decisions, &fragment, Profile::Deep).unwrap();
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
            (1, 0xa4),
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

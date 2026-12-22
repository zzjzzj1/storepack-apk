//! Reference recovery of the dynamic code lengths from the *actual* tokens.
//! Two ordered queues, stable tie order (leaf before node), bounded code depth.
use super::*;
use crate::deflate::{distance_parts, CL_ORDER, LENGTH_CODES};
pub(super) struct Histogram {
    pub(super) ll: [u32; 288],
    pub(super) dd: [u32; 32],
    pub(super) count: usize,
}
impl Histogram {
    pub(super) fn empty() -> Self {
        Self {
            ll: [0; 288],
            dd: [0; 32],
            count: 0,
        }
    }
    fn insert(&mut self, n: usize, d: usize) {
        self.ll[LENGTH_CODES[n].symbol as usize] += 1;
        self.dd[distance_parts(d as u32 - 1).0] += 1;
    }
    pub(super) fn observe(
        &mut self,
        plain: &[u8],
        start: usize,
        dec: &[Decision],
        tail: usize,
    ) -> usize {
        let mut p = start;
        for d in dec {
            let i = d.at as usize;
            assert_eq!(i, p + d.run as usize);
            for &b in &plain[p..i] {
                self.ll[b as usize] += 1;
            }
            self.insert(
                (d.token.len - 3) as usize + usize::from(d.alt),
                d.token.dist as usize,
            );
            self.count += 1 + d.run as usize;
            p = i + d.token.len as usize;
        }
        for &b in &plain[p..p + tail] {
            self.ll[b as usize] += 1;
        }
        self.count += tail;
        self.ll[256] += 1;
        p + tail
    }
}
#[inline(never)]
fn lengths<const N: usize, const K: usize>(freq: &[u32; N], limit: usize) -> [u8; N] {
    let mut sorted = [0u32; N];
    let mut count = 0;
    for (i, &f) in freq.iter().enumerate() {
        if f != 0 {
            sorted[count] = (f << 9) | (i as u32);
            count += 1;
        }
    }
    let mut out = [0u8; N];
    let leaves = &mut sorted[..count];
    if count < 2 {
        let at = if count == 0 {
            0
        } else {
            leaves[0] as usize & 511
        };
        out[at] = 1;
        out[usize::from(at == 0)] = 1;
        return out;
    }
    if K > 0 && N >= 256 {
        let mut hist = [0u16; 129];
        for v in leaves.iter() {
            hist[((v >> 9) as usize).min(K)] += 1;
        }
        let mut end = 0;
        for v in &mut hist[1..=K] {
            end += *v;
            *v = end;
        }
        let mut tmp = [0u32; N];
        for &v in leaves.iter().rev() {
            let k = ((v >> 9) as usize).min(K);
            hist[k] -= 1;
            tmp[hist[k] as usize] = v;
        }
        leaves.copy_from_slice(&tmp[..count]);
        leaves[hist[K] as usize..].sort_unstable();
    } else {
        leaves.sort_unstable();
    }
    let mut nodes = [0u32; N];
    let mut parents = [0u16; N];
    let (mut x, mut y) = (0, 0);
    for i in 0..count - 1 {
        let mut total = 0;
        for _ in 0..2 {
            if x < count && (y == i || (leaves[x] >> 9) <= nodes[y]) {
                total += leaves[x] >> 9;
                x += 1;
            } else {
                parents[y] = i as u16;
                total += nodes[y];
                y += 1;
            }
        }
        nodes[i] = total;
    }
    // The root is split in two. Each internal node replaces one leaf by two.
    let mut widths = [0u16; 17];
    widths[1] = 2;
    parents[count - 2] = 0;
    for i in (0..count - 2).rev() {
        let h = parents[parents[i] as usize] + 1;
        parents[i] = h;
        let mut depth = h as usize;
        if depth >= limit {
            depth = limit - 1;
            while depth > 0 && widths[depth] == 0 {
                depth -= 1;
            }
        }
        widths[depth] -= 1;
        widths[depth + 1] += 2;
    }
    let mut off = 0;
    for n in (1..=limit).rev() {
        for &v in &leaves[off..off + widths[n] as usize] {
            out[(v & 511) as usize] = n as u8;
        }
        off += widths[n] as usize;
    }
    out
}
fn lengths_rle(lengths: &[u8], freq: &mut [u32; 19], out: &mut Vec<u8>) {
    let mut i = 0;
    while i < lengths.len() {
        let len = lengths[i];
        let j = i;
        i += 1;
        while i < lengths.len() && lengths[i] == len {
            i += 1;
        }
        let mut count = i - j;
        if len == 0 {
            while count >= 3 {
                let k = count.min(138);
                let (symbol, base) = if k >= 11 { (18, 28 - 11) } else { (17, 20 - 3) };
                freq[symbol] += 1;
                out.push((base + k) as u8);
                count -= k;
            }
        } else {
            out.push(len);
            freq[len as usize] += 1;
            count -= 1;
            while count >= 3 {
                let k = count.min(6);
                freq[16] += 1;
                out.push((16 + k - 3) as u8);
                count -= k;
            }
        }
        for _ in 0..count {
            out.push(len);
            freq[len as usize] += 1;
        }
    }
}
pub(super) fn build(freq: &Histogram, limit: usize, out: &mut Vec<u8>) {
    let ll = lengths::<288, 0>(&freq.ll, limit);
    let dd = lengths::<32, 0>(&freq.dd, limit);
    let nl = ll.iter().rposition(|&x| x != 0).unwrap() + 1;
    let nd = dd.iter().rposition(|&x| x != 0).unwrap() + 1;
    let mut cl = [0u32; 19];
    out.clear();
    out.resize(22, 0);
    lengths_rle(&ll[..nl], &mut cl, out);
    lengths_rle(&dd[..nd], &mut cl, out);
    let lens = lengths::<19, 0>(&cl, 7);
    let nc = (CL_ORDER.iter().rposition(|&i| lens[i] != 0).unwrap() + 1).max(4);
    out[0] = (nl - 257) as u8;
    out[1] = (nd - 1) as u8;
    out[2] = (nc - 4) as u8;
    for (v, &i) in out[3..].iter_mut().zip(CL_ORDER.iter()) {
        *v = lens[i];
    }
    out.copy_within(22.., 3 + nc);
    out.truncate(out.len() - 19 + nc);
}
pub(super) fn default_width(n: usize) -> usize {
    if n > 18000 {
        12
    } else if n > 7000 {
        11
    } else if n > 2000 {
        10
    } else {
        9
    }
}
pub(super) fn split<'a>(c: &mut Cursor<'a>) -> Result<&'a [u8]> {
    let before = c.0;
    let meta = c.take(3)?;
    c.take(4 + meta[2] as usize)?;
    let mut left = 258 + meta[0] as usize + meta[1] as usize;
    while left > 0 {
        let n = match c.byte()? {
            0..=15 => 1,
            n @ 16..=19 => n - 13,
            n @ 20..=155 => n - 17,
            _ => return Err(invalid("bad lengths")),
        };
        left = left
            .checked_sub(n as usize)
            .ok_or_else(|| invalid("oversized lengths"))?;
    }
    Ok(&before[..before.len() - c.0.len()])
}
pub(super) fn compact(plain: &[u8], dec: &[Decision], f: &Fragment) -> Result<Vec<u8>> {
    let mut plain_pos = 0;
    let mut start_dec = 0;
    let mut h = Cursor(&f.columns.headers);
    let mut new = Vec::new();
    let mut table = Vec::with_capacity(TREE_BYTES);
    for _ in 0..f.blocks {
        let tag = h.byte()?;
        if (tag >> 1) & 3 == 0 {
            let a = h.take(3)?;
            plain_pos += u16::from_le_bytes([a[1], a[2]]) as usize;
            new.push(tag);
            new.extend_from_slice(a);
            if tag & 1 != 0 {
                new.push(h.byte()?);
            }
            continue;
        }
        let old = if (tag >> 1) & 3 == 2 {
            split(&mut h)?
        } else {
            &[]
        };
        let n = h.var()? as usize;
        let tail = h.var()? as usize;
        let mut freq = Histogram::empty();
        let end = start_dec + n;
        plain_pos = freq.observe(plain, plain_pos, &dec[start_dec..end], tail);
        start_dec = end;
        // When a complete block has many literals the token count can exceed the
        // scratch limit. Stage match tuples and literal counts instead of every token.
        let sparse = freq.count > CAP
            && freq.count <= SPARSE_LIMIT
            && n <= CAP
            && n + dec[end - n..end]
                .iter()
                .map(|x| x.run as usize / 255)
                .sum::<usize>()
                <= CAP;
        let mut same = false;
        if matches!(tag, 4 | 5) && (freq.count <= CAP || sparse) && freq.count <= old.len() * 1000 {
            build(&freq, default_width(freq.count), &mut table);
            same = table == old;
        }
        if same {
            new.push(tag | if sparse { SPARSE } else { DENSE });
        } else {
            new.push(tag);
            new.extend_from_slice(old);
        }
        var(&mut new, n as u32);
        var(&mut new, tail as u32);
        if tag & 1 != 0 && tag & MORE == 0 {
            new.push(h.byte()?);
        }
    }
    if !h.0.is_empty() || start_dec != dec.len() || plain_pos != plain.len() {
        return Err(invalid("inconsistent prediction trace"));
    }
    Ok(new)
}

// Emit already-known lengths directly. Tree definition by the original ordered tuple.
pub(super) fn emit<const K: usize>(
    freq: &Histogram,
    limit: usize,
    out: &mut Vec<u8>,
    w: &mut Writer<'_>,
) -> Result<Trees> {
    use crate::huffman::{Book, Trees};
    let ll = lengths::<288, K>(&freq.ll, limit);
    let dd = lengths::<32, 0>(&freq.dd, limit);
    let nl = ll.iter().rposition(|&x| x != 0).unwrap() + 1;
    let nd = dd.iter().rposition(|&x| x != 0).unwrap() + 1;
    let mut cl = [0u32; 19];
    out.clear();
    lengths_rle(&ll[..nl], &mut cl, out);
    lengths_rle(&dd[..nd], &mut cl, out);
    let lens = lengths::<19, 0>(&cl, 7);
    let nc = (CL_ORDER.iter().rposition(|&i| lens[i] != 0).unwrap() + 1).max(4);
    w.put(((nl - 257) | ((nd - 1) << 5) | ((nc - 4) << 10)) as u32, 14)?;
    let mut bits = 0u64;
    for (j, &idx) in CL_ORDER[..nc].iter().enumerate() {
        bits |= u64::from(lens[idx]) << (j * 3);
    }
    w.put_wide(bits, 3 * (nc as u8))?;
    let cl = Book::<19>::from_lengths(&lens)?;
    for &t in out.iter() {
        let (sym, bits, width) = match t {
            0..=15 => (t as usize, 0, 0),
            16..=19 => (16, t - 16, 2),
            20..=27 => (17, t - 20, 3),
            _ => (18, t - 28, 7),
        };
        let code = cl.code(sym)?;
        w.put(
            (code.bits as u32) | ((bits as u32) << code.len),
            code.len + width,
        )?;
    }
    Ok(Trees {
        ll: Book::<288>::from_lengths(&ll[..nl])?,
        dd: Book::<32>::from_lengths(&dd[..nd])?,
    })
}

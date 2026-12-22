//! Reference columns that need no class metadata. Fields usually advance
//! through the declarations of a class. Strings, types and callees tend to
//! reuse a small vocabulary. Only the server counts occurrences.
use super::*;

const COUNT: usize = N - STR;
const ESC: u8 = 255;
const FIELD_END: usize = FREF + 4;

// Local ranks in directory members can reserve part of the alphabet.
// Resolve ties by input id to keep output independent of hash seeds.
pub(super) fn popular(counts: &[u32], ids: &mut [u16], limit: usize) -> usize {
    ids.sort_unstable_by_key(|&id| (std::cmp::Reverse(counts[id as usize]), id));
    ids.iter()
        .take(limit)
        .take_while(|&&id| counts[id as usize] >= 5)
        .count()
}

pub(super) fn pack(cols: &mut [Vec<u8>; N], directory: bool) {
    let mut counts = vec![0u32; 65536];
    let mut codes = vec![ESC; 65536];
    let mut distinct = Vec::new();
    let end = if directory { FREF } else { N };
    for (column, lane) in cols.iter_mut().enumerate().take(end).skip(STR) {
        let words = lane.as_chunks::<2>().0;
        if (FREF..FIELD_END).contains(&column) {
            let mut prev = 0;
            let mut out = Vec::new();
            for &bytes in words {
                let id = u32::from(u16::from_le_bytes(bytes));
                var(&mut out, zigzag(id.wrapping_sub(prev)));
                prev = id;
            }
            *lane = out;
            continue;
        }
        for &bytes in words {
            let id = u16::from_le_bytes(bytes);
            let count = &mut counts[id as usize];
            if *count == 0 {
                distinct.push(id);
            }
            *count += 1;
        }
        let n = popular(&counts, &mut distinct, ESC as usize);
        let mut out = vec![n as u8];
        for (index, &id) in distinct[..n].iter().enumerate() {
            codes[id as usize] = index as u8;
            out.extend(id.to_le_bytes());
        }
        // Keep the escape words alongside their selectors for calls. For
        // pool lookups they go after the fixed-width array of selectors.
        if column < FREF {
            var(&mut out, words.len() as u32);
        }
        let mut spill = Vec::new();
        for &bytes in words {
            let symbol = codes[u16::from_le_bytes(bytes) as usize];
            out.push(symbol);
            if symbol == ESC {
                if column < FREF {
                    spill.extend(bytes);
                } else {
                    out.extend(bytes);
                }
            }
        }
        out.extend(spill);
        for id in distinct.drain(..) {
            codes[id as usize] = ESC;
            counts[id as usize] = 0;
        }
        *lane = out;
    }
}

pub(super) struct Reader<'a> {
    labels: [&'a [[u8; 2]]; COUNT],
    literals: [Cursor<'a>; FREF - STR],
    fields: [u32; FIELD_END - FREF],
}

impl<'a> Reader<'a> {
    pub(super) fn open(cols: &mut [Cursor<'a>; N], directory: bool) -> Result<Self> {
        let mut reader = Self {
            labels: [&[]; COUNT],
            literals: [Cursor(&[]); FREF - STR],
            fields: [0; FIELD_END - FREF],
        };
        let end = if directory { FREF } else { N };
        for (column, lane) in cols.iter_mut().enumerate().take(end).skip(STR) {
            if (FREF..FIELD_END).contains(&column) {
                continue;
            }
            let n = lane.byte()? as usize;
            reader.labels[column - STR] = lane.take(n * 2)?.as_chunks::<2>().0;
            if column < FREF {
                let count = lane.var()? as usize;
                let codes = Cursor(lane.take(count)?);
                reader.literals[column - STR] = std::mem::replace(lane, codes);
            }
        }
        Ok(reader)
    }

    #[inline]
    pub(super) fn read(&mut self, column: usize, lane: &mut Cursor<'a>) -> Result<u16> {
        if (FREF..FIELD_END).contains(&column) {
            let last = &mut self.fields[column - FREF];
            *last = last.wrapping_add(unzigzag(lane.var()?));
            return narrow(*last);
        }
        let symbol = lane.byte()?;
        if symbol == ESC {
            return if column < FREF {
                read16(&mut self.literals[column - STR])
            } else {
                read16(lane)
            };
        }
        let id = self.labels[column - STR]
            .get(symbol as usize)
            .ok_or_else(|| invalid("unlisted DEX reference"))?;
        Ok(u16::from_le_bytes(*id))
    }
    pub(super) fn finish(self) -> Result<()> {
        finish(&self.literals)
    }
}

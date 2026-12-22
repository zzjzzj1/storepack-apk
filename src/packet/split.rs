//! Server-side partitioning. A cut between packets is also a cut between
//! contiguous ranges in the original signed APK, even for O2 streaming packets.
use super::{read_header, stored, write_header, Headers, ARCHIVE_HEADER};
use crate::bytes::invalid;
use std::io::{self, Read, Seek, SeekFrom, Write};

/// One standalone APKR file and the APK range it restores. All offsets are
/// zero-based. The source range contains packets only, without a file header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SplitPart {
    pub source_offset: u64,
    pub source_length: u64,
    pub apk_offset: u64,
    pub apk_length: u64,
    pub frame_count: usize,
}

impl SplitPart {
    /// Download length including this part's own APKR header.
    pub fn apkr_length(&self) -> u64 {
        ARCHIVE_HEADER as u64 + self.source_length
    }

    /// Write an independently restorable APKR from the unchanged source used
    /// to plan this split. Discard partial output on error.
    pub fn write_to(
        &self,
        source: &mut (impl Read + Seek),
        dst: &mut impl Write,
    ) -> io::Result<()> {
        source.seek(SeekFrom::Start(self.source_offset))?;
        write_header(dst, self.apk_length)?;
        if io::copy(&mut source.take(self.source_length), dst)? != self.source_length {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Boundary {
    source: u64,
    apk: u64,
}

/// Plan exactly `parts` nonempty, adjacent ranges, minimizing the largest
/// download. Reads the archive from the beginning and retains only packet
/// boundaries. Checks lengths and frame headers without decompressing data
/// or verifying checksums. Keep the source immutable until all parts are copied.
pub fn plan_split(source: &mut (impl Read + Seek), parts: usize) -> io::Result<Vec<SplitPart>> {
    if parts == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "parts must be positive",
        ));
    }
    plan(source, Some(parts))
}

/// Make one standalone part for every physical frame. In O3, this retains
/// the restart boundaries chosen at pack time, without opening a Zstd frame.
pub fn plan_split_auto(source: &mut (impl Read + Seek)) -> io::Result<Vec<SplitPart>> {
    plan(source, None)
}

fn plan(source: &mut (impl Read + Seek), parts: Option<usize>) -> io::Result<Vec<SplitPart>> {
    let end = source.seek(SeekFrom::End(0))?;
    source.rewind()?;
    let mut headers = Headers::new(read_header(source, usize::MAX)?);
    let mut pos = Boundary {
        source: ARCHIVE_HEADER as u64,
        apk: 0,
    };
    let mut boundaries = vec![pos];
    while let Some(info) = headers.next(source)? {
        pos.source = pos
            .source
            .checked_add(info.header_len() as u64)
            .and_then(|p| p.checked_add(info.compressed as u64))
            .filter(|&p| p <= end)
            .ok_or_else(|| invalid("truncated packet frame"))?;
        let mut prefix = [0; stored::PREFIX];
        let prefix = &mut prefix[..info.compressed.min(stored::PREFIX)];
        source.read_exact(prefix)?;
        info.validate_prefix(prefix)?;
        source.seek(SeekFrom::Start(pos.source))?;
        pos.apk += info.output as u64;
        boundaries.push(pos);
    }
    if pos.source != end {
        return Err(invalid("unexpected trailing packet data"));
    }
    let frames = boundaries.len() - 1;
    let parts = parts.unwrap_or(frames);
    if parts == 0 {
        return Err(invalid("cannot split an empty archive"));
    }
    if parts > frames {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("requested {parts} parts, but the APKR contains only {frames} frames"),
        ));
    }
    let cuts = if frames == parts {
        (0..=frames).collect()
    } else {
        partition(&boundaries, parts)
    };
    Ok(cuts
        .windows(2)
        .map(|pair| {
            let a = boundaries[pair[0]];
            let b = boundaries[pair[1]];
            SplitPart {
                source_offset: a.source,
                source_length: b.source - a.source,
                apk_offset: a.apk,
                apk_length: b.apk - a.apk,
                frame_count: pair[1] - pair[0],
            }
        })
        .collect())
}

// At a fixed cap, taking the longest possible prefix minimizes the number
// of parts. Any solution with fewer parts can be subdivided at unused cuts.
fn partition(b: &[Boundary], parts: usize) -> Vec<usize> {
    partition_by(b.len() - 1, parts, |i| b[i].source)
}

/// Shared by download splitting (compressed bytes) and the O3 packer
/// (restored APK bytes). Offsets are monotone, indexed from 0 to frames.
pub(crate) fn partition_by(frames: usize, parts: usize, at: impl Fn(usize) -> u64) -> Vec<usize> {
    debug_assert!((1..=frames).contains(&parts));
    let total = at(frames) - at(0);
    let mut lo = total.div_ceil(parts as u64);
    for i in 1..=frames {
        lo = lo.max(at(i) - at(i - 1));
    }
    let mut hi = total;
    while lo < hi {
        let cap = lo + (hi - lo) / 2;
        let mut start = at(0);
        let mut needed = 1;
        for i in 1..=frames {
            if at(i) - start > cap {
                start = at(i - 1);
                needed += 1;
                if needed > parts {
                    break;
                }
            }
        }
        if needed <= parts {
            hi = cap;
        } else {
            lo = cap + 1;
        }
    }

    // Pack backwards to find the earliest feasible start of each suffix.
    // Then choose the cut nearest the remaining average without exceeding
    // the optimal cap. A single huge frame needn't force a tiny last part.
    let mut cuts = vec![frames; parts + 1];
    cuts[0] = 0;
    for i in (1..parts).rev() {
        let end = cuts[i + 1];
        let mut j = end;
        while j > i && at(end) - at(j - 1) <= lo {
            j -= 1;
        }
        cuts[i] = j;
    }
    for i in 1..parts {
        let prev = cuts[i - 1];
        let len = |j: usize| at(j) - at(prev);
        let target = len(frames).div_ceil((parts + 1 - i) as u64);
        let mut j = cuts[i].max(prev + 1);
        while j < frames - (parts - i)
            && len(j + 1) <= lo
            && len(j + 1).abs_diff(target) < len(j).abs_diff(target)
        {
            j += 1;
        }
        cuts[i] = j;
    }
    cuts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boundaries(weights: &[u64]) -> Vec<Boundary> {
        let mut b = vec![Boundary { source: 16, apk: 0 }];
        for &n in weights {
            let prev = *b.last().unwrap();
            b.push(Boundary {
                source: prev.source + n,
                apk: prev.apk + 1,
            });
        }
        b
    }

    #[test]
    fn largest_download_is_optimal_for_every_small_partition() {
        // Enumerate all possible cuts independently of the planner, including
        // ties, a single part, and one part per frame.
        for n in 1..=7 {
            for mut code in 0..3usize.pow(n as u32) {
                let weights: Vec<_> = (0..n)
                    .map(|_| {
                        let w = [1, 3, 10][code % 3];
                        code /= 3;
                        w
                    })
                    .collect();
                let b = boundaries(&weights);
                let mut best = vec![u64::MAX; n + 1];
                for mask in 0usize..1 << (n - 1) {
                    let mut start = 0;
                    let mut largest = 0;
                    for end in 1..=n {
                        if end == n || mask & (1 << (end - 1)) != 0 {
                            largest = largest.max(b[end].source - b[start].source);
                            start = end;
                        }
                    }
                    let count = mask.count_ones() as usize + 1;
                    best[count] = best[count].min(largest);
                }
                for (parts, &optimal) in best.iter().enumerate().skip(1) {
                    let cuts = partition(&b, parts);
                    assert_eq!((cuts.len(), cuts[0], cuts[parts]), (parts + 1, 0, n));
                    assert!(cuts.windows(2).all(|w| w[0] < w[1]));
                    let max = cuts
                        .windows(2)
                        .map(|w| b[w[1]].source - b[w[0]].source)
                        .max();
                    assert_eq!(max, Some(optimal), "weights={weights:?} cuts={cuts:?}");
                }
            }
        }
    }

    #[test]
    fn oversized_frame_leaves_the_other_parts_balanced() {
        let b = boundaries(&[1 << 34, 1, 1, 1, 1, 1, 1]);
        assert_eq!(partition(&b, 3), [0, 1, 4, 7]);
    }
}

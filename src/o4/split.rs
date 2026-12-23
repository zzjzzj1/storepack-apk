use super::O4Index;
use crate::bytes::{invalid, Result};
use std::io::{Read, Write};

/// A contiguous download range, addressed by group IDs, not by one APK offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct O4Part {
    pub first_group: usize,
    pub group_count: usize,
    pub source_offset: u64,
    pub source_length: u64,
    pub apk_length: usize,
}

impl O4Index {
    /// Divide an O4 archive into consecutive groups without recompression.
    /// None selects exactly one group per response. Distribute the shared
    /// index (bytes 0..index_bytes()) once, independently of these ranges.
    pub fn parts(&self, count: Option<usize>) -> Result<Vec<O4Part>> {
        let groups = self.groups();
        let n = count.unwrap_or(groups.len());
        if n == 0 || n > groups.len() {
            return Err(invalid("expected 1 to the number of O4 groups"));
        }
        let start = |id: usize| {
            groups
                .get(id)
                .map_or(self.archive_bytes(), |g| g.source_offset)
        };
        let cuts = crate::packet::split::partition_by(groups.len(), n, start);
        Ok(cuts
            .windows(2)
            .map(|cut| {
                let a = cut[0];
                let b = cut[1];
                O4Part {
                    first_group: a,
                    group_count: b - a,
                    source_offset: start(a),
                    source_length: start(b) - start(a),
                    apk_length: groups[a..b].iter().map(|g| g.apk_length).sum(),
                }
            })
            .collect())
    }

    /// Copy and check complete group payloads from the supplied stream,
    /// which must be positioned at the first group's source offset.
    pub fn copy_groups(
        &self,
        first: usize,
        count: usize,
        mut src: impl Read,
        mut dst: impl Write,
    ) -> Result<()> {
        let mut buf = crate::decode::buffer(128 << 10)?;
        for g in self.span(first, count)? {
            let mut remaining = g.source_length;
            let mut crc = crc32fast::Hasher::new();
            while remaining != 0 {
                let n = remaining.min(buf.len());
                src.read_exact(&mut buf[..n])?;
                crc.update(&buf[..n]);
                dst.write_all(&buf[..n])?;
                remaining -= n;
            }
            if crc.finalize() != g.source_crc {
                return Err(invalid("O4 group checksum mismatch"));
            }
        }
        Ok(())
    }
}

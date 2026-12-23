//! File-only O4. No record reordering queue: output ranges are checked
//! against a single immutable directory before writing.
use super::{At, Codec, Condvar, File, FileExt, Mutex};
use crate::{
    bytes::{invalid, Result},
    o4::{self, O4Index, Pool},
    packet,
};
use rayon::prelude::*;
use std::{
    cmp::Reverse,
    io::{self, Read},
    sync::atomic::{AtomicUsize, Ordering},
};

fn decode_one(
    pool: &Pool,
    index: &O4Index,
    group: usize,
    input: &mut impl Read,
    dst: &File,
) -> Result<usize> {
    pool.decode(index, group, input, |offset, bytes| {
        dst.write_all_at(bytes, offset as u64)
    })
}

impl Codec {
    pub(super) fn restore_o4_file(
        &self,
        src: &File,
        dst: &File,
        limit: usize,
        len: u64,
    ) -> Result<usize> {
        let index = O4Index::read(&mut At { file: src, pos: 0 }, limit)?;
        if index.archive_bytes() != len {
            return Err(invalid("O4 archive length mismatch"));
        }
        let pool = index.allowance(self.threads(), self.stream_budget)?;
        let mut order = Vec::new();
        order
            .try_reserve_exact(index.groups().len())
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        order.extend(0..index.groups().len());
        order.sort_unstable_by_key(|&i| (Reverse(index.groups()[i].source_length), i));
        dst.set_len(index.apk_bytes() as u64)?;
        let next = AtomicUsize::new(0);
        let work = || -> Result<()> {
            while let Some(&id) = order.get(next.fetch_add(1, Ordering::Relaxed)) {
                let mut src = At {
                    file: src,
                    pos: index.groups()[id].source_offset,
                };
                if let Err(e) = decode_one(&pool, &index, id, &mut src, dst) {
                    next.store(order.len(), Ordering::Relaxed);
                    return Err(e);
                }
            }
            Ok(())
        };
        if pool.slots == 1 || self.pool.current_thread_index().is_some() {
            work()?
        } else {
            self.pool
                .install(|| (0..pool.slots).into_par_iter().try_for_each(|_| work()))?
        }
        Ok(index.apk_bytes())
    }

    /// Restore a single sequential response to a new, empty, non-append
    /// regular file. The current group can start before the download ends.
    /// No other thread reads the source. Discard partial output on failure.
    pub fn restore_to_file(&self, mut src: impl Read, dst: &File, limit: usize) -> Result<usize> {
        let meta = dst.metadata()?;
        if !meta.is_file() || meta.len() != 0 {
            return Err(invalid("expected empty regular output file"));
        }
        let mut header = [0u8; packet::ARCHIVE_HEADER];
        src.read_exact(&mut header)?;
        let size = packet::read_header(&mut &header[..], limit)?;
        let mut mode = [0u8; 1];
        if size != 0 {
            src.read_exact(&mut mode)?
        }
        let mut source = header
            .as_slice()
            .chain(&mode[..usize::from(size != 0)])
            .chain(src);
        if mode[0] != o4::MODE {
            return self.restore_stream(&mut source, At { file: dst, pos: 0 }, limit);
        }
        let index = O4Index::read(&mut source, limit)?;
        let pool = index.allowance(1, self.stream_budget)?;
        dst.set_len(size as u64)?;
        for id in 0..index.groups().len() {
            decode_one(&pool, &index, id, &mut source, dst)?;
        }
        o4::eof(&mut source)?;
        Ok(size)
    }

    /// Bind one validated O4 directory to one private working APK. The file
    /// must be empty or already sized for this archive. A resumed file has
    /// no implicit completed groups; use reuse_group to verify cached output.
    pub fn open_o4_session(&self, index: O4Index, output: File) -> Result<O4Session> {
        O4Session::open(index, output, self.threads(), self.stream_budget)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Missing,
    Active,
    Complete,
}
struct Progress {
    active: usize,
    groups: Vec<Status>,
}

/// Shared budget and positioned file for concurrent range requests. The
/// caller owns the file exclusively, handles transport and publishes only
/// after finish succeeds. There is no download cache inside the codec.
pub struct O4Session {
    index: O4Index,
    output: File,
    pool: Pool,
    state: Mutex<Progress>,
    released: Condvar,
}

struct Request<'a> {
    session: &'a O4Session,
    ids: std::ops::Range<usize>,
    success: bool,
}
impl Drop for Request<'_> {
    fn drop(&mut self) {
        let mut s = self.session.state.lock().unwrap_or_else(|e| e.into_inner());
        s.active -= 1;
        s.groups[self.ids.clone()].fill(if self.success {
            Status::Complete
        } else {
            Status::Missing
        });
        self.session.released.notify_all();
    }
}

impl O4Session {
    fn open(index: O4Index, output: File, threads: usize, budget: packet::Budget) -> Result<Self> {
        let pool = index.allowance(threads, budget)?;
        let meta = output.metadata()?;
        let size = index.apk_bytes() as u64;
        if !meta.is_file() || !(meta.len() == 0 || meta.len() == size) {
            return Err(invalid("wrong O4 working file length"));
        }
        let mut groups = Vec::new();
        groups
            .try_reserve_exact(index.groups().len())
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        groups.resize(index.groups().len(), Status::Missing);
        if meta.len() == 0 {
            output.set_len(size)?
        }
        Ok(Self {
            index,
            output,
            pool,
            state: Mutex::new(Progress { active: 0, groups }),
            released: Condvar::new(),
        })
    }
    pub fn index(&self) -> &O4Index {
        &self.index
    }

    fn request(&self, first: usize, count: usize) -> Result<Request<'_>> {
        self.index.span(first, count)?;
        let ids = first..first + count;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if state.groups[ids.clone()]
                .iter()
                .any(|s| *s != Status::Missing)
            {
                return Err(invalid("O4 group already active or complete"));
            }
            if state.active < self.pool.slots {
                break;
            }
            state = self.released.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.groups[ids.clone()].fill(Status::Active);
        state.active += 1;
        Ok(Request {
            session: self,
            ids,
            success: false,
        })
    }
    /// Restore exactly one complete Brotli payload (without the directory).
    pub fn restore_group(&self, id: usize, src: impl Read) -> Result<usize> {
        self.restore_groups(id, 1, src)
    }
    /// Restore consecutive whole groups in a single response, with no
    /// frame headers or trailing bytes. Failed requests can be repeated.
    pub fn restore_groups(&self, first: usize, count: usize, mut src: impl Read) -> Result<usize> {
        let mut req = self.request(first, count)?;
        let mut bytes = 0;
        for id in req.ids.clone() {
            bytes += decode_one(&self.pool, &self.index, id, &mut src, &self.output)?;
        }
        o4::eof(&mut src)?;
        req.success = true;
        Ok(bytes)
    }
    /// Check one group's existing output using its ranges and CRC32. A false
    /// result leaves the group missing. CRC32 does not authenticate an APK.
    pub fn reuse_group(&self, id: usize) -> Result<bool> {
        let mut req = self.request(id, 1)?;
        let g = self.index.group(id)?;
        let mut buf = crate::decode::buffer(128 << 10)?;
        let mut crc = crc32fast::Hasher::new();
        let mut check = |mut offset: usize, mut left: usize| -> Result<()> {
            while left != 0 {
                let n = left.min(buf.len());
                self.output.read_exact_at(&mut buf[..n], offset as u64)?;
                crc.update(&buf[..n]);
                offset += n;
                left -= n;
            }
            Ok(())
        };
        if self.index.reordered() {
            for i in g.first..g.first + g.record_count {
                let (pos, n) = self.index.record(i)?;
                check(pos, n)?;
            }
        } else {
            check(g.output_start, g.apk_length)?
        }
        req.success = crc.finalize() == g.output_crc;
        Ok(req.success)
    }
    /// Flush before persisting the caller's completed-group list.
    pub fn sync_data(&self) -> Result<()> {
        self.output.sync_data()
    }
    /// Check coverage without closing the file or implicitly forcing a flush.
    pub fn finish(&self) -> Result<usize> {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.groups.iter().any(|&x| x != Status::Complete)
            || self.output.metadata()?.len() != self.index.apk_bytes() as u64
        {
            return Err(invalid("incomplete O4 working APK"));
        }
        Ok(self.index.apk_bytes())
    }
}

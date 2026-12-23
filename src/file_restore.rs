//! Positioned I/O for a completed download. Each job writes a disjoint final
//! APK range. A completed frame releases its budget for the next frame.
mod o4;
use crate::bytes::{invalid, Result};
use crate::{packet, stored, Codec};
pub use o4::O4Session;
use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::{Condvar, Mutex};

struct At<'a> {
    file: &'a File,
    pos: u64,
}
impl Read for At<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read_at(buf, self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
}
impl Write for At<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write_at(buf, self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Capacity {
    slots: usize,
    held: usize,
    error: Option<io::Error>,
}

impl Capacity {
    fn has_room(&self, bytes: usize, budget: usize) -> bool {
        // A STORED window larger than the budget is admitted only when idle.
        // Count its full cost even if the next frame raises the O2 budget.
        self.slots != 0 && self.held <= budget.saturating_sub(bytes)
    }
}

struct FrameWindow {
    free: Mutex<Capacity>,
    completed: Condvar,
}

impl FrameWindow {
    fn new(slots: usize) -> Self {
        Self {
            free: Mutex::new(Capacity {
                slots,
                held: 0,
                error: None,
            }),
            completed: Condvar::new(),
        }
    }

    // Only the thread reading frame headers waits here.
    fn reserve(&self, bytes: usize, budget: usize) -> Result<Reservation<'_>> {
        let mut free = self
            .completed
            .wait_while(self.free.lock().unwrap(), |free| {
                free.error.is_none() && !free.has_room(bytes, budget)
            })
            .unwrap();
        if let Some(error) = free.error.take() {
            return Err(error);
        }
        free.slots -= 1;
        free.held += bytes;
        Ok(Reservation {
            window: self,
            bytes,
            error: None,
        })
    }

    fn finish(self) -> Result<()> {
        self.free.into_inner().unwrap().error.map_or(Ok(()), Err)
    }
}

struct Reservation<'a> {
    window: &'a FrameWindow,
    bytes: usize,
    error: Option<io::Error>,
}

impl Reservation<'_> {
    fn run(mut self, restore: impl FnOnce() -> Result<()>) {
        self.error = restore().err();
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        // Release on unwind as well, so the submitter can always leave the scope.
        let mut free = self.window.free.lock().unwrap();
        free.slots += 1;
        free.held -= self.bytes;
        if free.error.is_none() {
            free.error = self.error.take();
        }
        self.window.completed.notify_one();
    }
}

// Subtract in u64 before narrowing. On 32-bit clients the target offset can
// be above 2 GiB even when the current part is only a few MiB.
fn segment_limit(output: &Metadata, offset: u64, limit: usize) -> Result<usize> {
    if !output.is_file() || offset >= output.len() {
        return Err(invalid("segment offset outside pre-sized target file"));
    }
    let available = usize::try_from(output.len() - offset).unwrap_or(usize::MAX);
    Ok(limit.min(available))
}

impl Codec {
    /// Restore a completed download using positioned I/O and the codec's worker
    /// pool. Supply distinct regular files, with an empty, writable, non-append
    /// destination. File offsets are preserved. Discard partial output on error.
    pub fn restore_file(&self, source: &File, destination: &File, limit: usize) -> Result<usize> {
        self.restore_file_at(source, destination, None, limit)
    }

    /// Restore one standalone APKR part into a pre-sized, non-append file.
    /// Set `limit` to the part's expected APK length, and use disjoint ranges
    /// for concurrent calls. On failure this range may need to be rewritten.
    pub fn restore_file_segment(
        &self,
        source: &File,
        destination: &File,
        apk_offset: u64,
        limit: usize,
    ) -> Result<usize> {
        self.restore_file_at(source, destination, Some(apk_offset), limit)
    }

    /// Restore one standalone APKR from a reader into a pre-sized file.
    /// The same range, limit and retry rules as `restore_file_segment` apply.
    pub fn restore_stream_segment(
        &self,
        source: impl Read,
        destination: &File,
        apk_offset: u64,
        limit: usize,
    ) -> Result<usize> {
        let limit = segment_limit(&destination.metadata()?, apk_offset, limit)?;
        let writer = At {
            file: destination,
            pos: apk_offset,
        };
        self.restore_stream(source, writer, limit)
    }

    fn restore_file_at(
        &self,
        source: &File,
        destination: &File,
        segment: Option<u64>,
        limit: usize,
    ) -> Result<usize> {
        let input = source.metadata()?;
        let output = destination.metadata()?;
        if !input.is_file() || !output.is_file() || (segment.is_none() && output.len() != 0) {
            return Err(invalid(
                "expected regular files and an empty destination for whole-file restore",
            ));
        }
        let (base, limit) = match segment {
            Some(offset) => {
                if input.dev() == output.dev() && input.ino() == output.ino() {
                    return Err(invalid(
                        "segment source and destination must be different files",
                    ));
                }
                (offset, segment_limit(&output, offset, limit)?)
            }
            None => (0, limit),
        };
        let mut cursor = At {
            file: source,
            pos: 0,
        };
        // One short read identifies file-oriented O4 without an extra
        // pread on the existing O1/O2/O3 file path.
        let size = if input.len() > packet::ARCHIVE_HEADER as u64 {
            let mut prefix = [0u8; packet::ARCHIVE_HEADER + 1];
            cursor.read_exact(&mut prefix)?;
            if crate::O4Index::matches(&prefix) {
                if segment.is_some() {
                    return Err(invalid("O4 ranges require a shared O4 directory"));
                }
                return self.restore_o4_file(source, destination, limit, input.len());
            }
            cursor.pos = packet::ARCHIVE_HEADER as u64;
            packet::read_header(&mut &prefix[..], limit)?
        } else {
            packet::read_header(&mut cursor, limit)?
        };
        let expected_file_len = if segment.is_some() {
            output.len()
        } else {
            destination.set_len(size as u64)?;
            size as u64
        };
        let max_jobs = self.threads().saturating_mul(2).min(16);
        let window = FrameWindow::new(max_jobs);
        let mut policy = self.stream_budget;
        // A caller running on this pool must never block a worker waiting for a peer.
        let inline = self.pool.current_thread_index().is_some();
        self.pool.in_place_scope(|scope| -> Result<()> {
            let mut offset = 0;
            let mut headers = packet::Headers::new(size);
            while let Some(info) = headers.next(&mut cursor)? {
                let src = cursor.pos;
                let end = src
                    .checked_add(info.compressed as u64)
                    .filter(|&end| end <= input.len())
                    .ok_or_else(|| invalid("truncated packet frame"))?;
                let budget = policy.for_mode(info.mode);
                if info.mode == packet::GROUPED
                    || (info.mode == packet::STREAMED && self.threads() > 1 && !inline)
                {
                    // A preceding job may still be writing. Charge the shared
                    // decoder once and each independent record as it arrives.
                    packet::records::with_records(
                        info,
                        &mut cursor,
                        budget,
                        |cost| window.reserve(cost, budget),
                        |records| {
                            while let Some(record) = records.next()? {
                                let reservation = window.reserve(record.memory(), budget)?;
                                let job = records.load(record)?;
                                let pos = base + offset as u64;
                                let restore = move || {
                                    job.write(&mut At {
                                        file: destination,
                                        pos,
                                    })
                                };
                                if inline || self.threads() == 1 {
                                    restore()?;
                                } else {
                                    scope.spawn(move |_| reservation.run(restore));
                                }
                                offset += record.output;
                            }
                            Ok(())
                        },
                    )?;
                    continue;
                }
                let mut cost = info.memory();
                if cost > budget {
                    return Err(invalid("packet exceeds streaming buffer budget"));
                }
                if info.mode == packet::STORED {
                    let mut prefix = [0; stored::PREFIX];
                    let prefix = &mut prefix[..info.compressed.min(stored::PREFIX)];
                    cursor.read_exact(prefix)?;
                    cost += stored::window_size(prefix, info.output)?;
                }
                let restore = move || {
                    info.transfer(
                        &mut At {
                            file: source,
                            pos: src,
                        },
                        &mut At {
                            file: destination,
                            pos: base + offset as u64,
                        },
                    )
                };
                if inline {
                    restore()?;
                } else {
                    let reservation = window.reserve(cost, budget)?;
                    scope.spawn(move |_| reservation.run(restore));
                }
                cursor.pos = end;
                offset += info.output;
            }
            if cursor.pos != input.len() {
                return Err(invalid("unexpected trailing packet data"));
            }
            Ok(())
        })?;
        window.finish()?;
        if destination.metadata()?.len() != expected_file_len {
            return Err(invalid("incorrect output file size; check append mode"));
        }
        Ok(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread, time::Duration};

    #[test]
    fn later_completion_admits_next_frame_while_first_is_still_reserved() {
        let window = FrameWindow::new(2);
        let timeout = Duration::from_secs(5);
        thread::scope(|scope| {
            let first = window.reserve(7, 10).unwrap();
            let second = window.reserve(3, 10).unwrap();
            let (started, events) = mpsc::channel();
            let window = &window;
            scope.spawn(move || {
                let next = window.reserve(3, 10).unwrap();
                started.send(3).unwrap();
                next.run(|| Ok(()));
                let exclusive = window.reserve(10, 10).unwrap();
                started.send(10).unwrap();
                exclusive.run(|| Ok(()));
            });
            // The third frame fits as soon as the second releases its 3 bytes.
            second.run(|| Ok(()));
            assert_eq!(events.recv_timeout(timeout).unwrap(), 3);
            assert!(matches!(events.try_recv(), Err(mpsc::TryRecvError::Empty)));
            first.run(|| Ok(()));
            assert_eq!(events.recv_timeout(timeout).unwrap(), 10);
        });
        window.finish().unwrap();
    }

    #[test]
    fn a_budget_increase_keeps_all_existing_reservations() {
        let window = FrameWindow::new(4);
        let first = window.reserve(35, 40).unwrap();
        assert!(!window.free.lock().unwrap().has_room(20, 40));
        let second = window.reserve(20, 100).unwrap();
        assert!(window.free.lock().unwrap().has_room(45, 100));
        assert!(!window.free.lock().unwrap().has_room(46, 100));
        assert!(!window.free.lock().unwrap().has_room(128, 100));
        drop((first, second));
        let large = window.reserve(128, 40).unwrap();
        assert!(!window.free.lock().unwrap().has_room(1, 100));
        drop(large);
        assert!(window.free.lock().unwrap().has_room(100, 100));
    }

    #[test]
    fn worker_error_reaches_waiting_submitter_or_final_join() {
        for wait_for_slot in [true, false] {
            let window = FrameWindow::new(1);
            let frame = window.reserve(10, 10).unwrap();
            let result = thread::scope(|scope| {
                scope.spawn(move || frame.run(|| Err(io::ErrorKind::WriteZero.into())));
                if wait_for_slot {
                    window.reserve(1, 10).map(drop)
                } else {
                    Ok(())
                }
            });
            let error = result.and_then(|()| window.finish()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        }
    }
}

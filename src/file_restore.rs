//! Positioned I/O for a completed download. Each job writes a disjoint final
//! APK range. A completed frame releases its budget for the next frame.
use crate::bytes::{invalid, Result};
use crate::{packet, stored, Codec};
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::os::unix::fs::FileExt;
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
    bytes: usize,
    error: Option<io::Error>,
}

struct FrameWindow {
    free: Mutex<Capacity>,
    completed: Condvar,
}

impl FrameWindow {
    fn new(slots: usize, bytes: usize) -> Self {
        Self {
            free: Mutex::new(Capacity {
                slots,
                bytes,
                error: None,
            }),
            completed: Condvar::new(),
        }
    }

    // Only the thread reading frame headers waits here.
    fn reserve(&self, bytes: usize) -> Result<Reservation<'_>> {
        let mut free = self
            .completed
            .wait_while(self.free.lock().unwrap(), |free| {
                free.error.is_none() && (free.slots == 0 || free.bytes < bytes)
            })
            .unwrap();
        if let Some(error) = free.error.take() {
            return Err(error);
        }
        free.slots -= 1;
        free.bytes -= bytes;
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
        free.bytes += self.bytes;
        if free.error.is_none() {
            free.error = self.error.take();
        }
        self.window.completed.notify_one();
    }
}

impl Codec {
    /// Restore a completed download using positioned I/O and the codec's worker
    /// pool. Supply distinct regular files, with an empty, writable, non-append
    /// destination. File offsets are preserved. Discard partial output on error.
    pub fn restore_file(&self, source: &File, destination: &File, limit: usize) -> Result<usize> {
        let input = source.metadata()?;
        let output = destination.metadata()?;
        if !input.is_file() || !output.is_file() || output.len() != 0 {
            return Err(invalid(
                "expected a regular input and an empty regular output file",
            ));
        }
        let mut cursor = At {
            file: source,
            pos: 0,
        };
        let mut magic = [0; 8];
        cursor.read_exact(&mut magic)?;
        if &magic != packet::MAGIC_V5 {
            cursor.pos = 0;
            return self.restore_stream(
                BufReader::new(cursor),
                At {
                    file: destination,
                    pos: 0,
                },
                limit,
            );
        }
        let size = packet::size_after_magic(&mut cursor, limit)?;
        destination.set_len(size as u64)?;
        let max_jobs = self.threads().saturating_mul(2).min(16);
        let window = FrameWindow::new(max_jobs, self.stream_budget);
        // A caller running on this pool must never block a worker waiting for a peer.
        let inline = self.pool.current_thread_index().is_some();
        self.pool.in_place_scope(|scope| -> Result<()> {
            let mut offset = 0;
            while offset < size {
                let info = packet::Info::read(&mut cursor, size - offset, packet::Version::V5)?;
                let src = cursor.pos;
                let end = src
                    .checked_add(info.compressed as u64)
                    .filter(|&end| end <= input.len())
                    .ok_or_else(|| invalid("truncated packet frame"))?;
                let mut cost = info.memory();
                if cost > self.stream_budget {
                    return Err(invalid("packet exceeds streaming buffer budget"));
                }
                if info.mode == packet::STORED {
                    let mut prefix = [0; stored::PREFIX];
                    let prefix = &mut prefix[..info.compressed.min(stored::PREFIX)];
                    cursor.read_exact(prefix)?;
                    // A frame whose Zstd window exceeds the budget runs alone.
                    cost =
                        (cost + stored::window_size(prefix, info.output)?).min(self.stream_budget);
                }
                let restore = move || {
                    info.transfer(
                        &mut At {
                            file: source,
                            pos: src,
                        },
                        &mut At {
                            file: destination,
                            pos: offset as u64,
                        },
                    )
                };
                if inline {
                    restore()?;
                } else {
                    let reservation = window.reserve(cost)?;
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
        if destination.metadata()?.len() != size as u64 {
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
        let window = FrameWindow::new(2, 10);
        let timeout = Duration::from_secs(5);
        thread::scope(|scope| {
            let first = window.reserve(7).unwrap();
            let second = window.reserve(3).unwrap();
            let (started, events) = mpsc::channel();
            let window = &window;
            scope.spawn(move || {
                let next = window.reserve(3).unwrap();
                started.send(3).unwrap();
                next.run(|| Ok(()));
                let exclusive = window.reserve(10).unwrap();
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
    fn worker_error_reaches_waiting_submitter_or_final_join() {
        for wait_for_slot in [true, false] {
            let window = FrameWindow::new(1, 10);
            let frame = window.reserve(10).unwrap();
            let result = thread::scope(|scope| {
                scope.spawn(move || frame.run(|| Err(io::ErrorKind::WriteZero.into())));
                if wait_for_slot {
                    window.reserve(1).map(drop)
                } else {
                    Ok(())
                }
            });
            let error = result.and_then(|()| window.finish()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        }
    }
}

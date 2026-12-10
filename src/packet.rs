//! Forward-only packets. Each frame and all information needed to replay it
//! precede the next packet; neither a seek nor a scratch file is needed.
use crate::bytes::{invalid, Result};
use crate::{format, global, tokens::Filters, RestoreProfile};
use memmap2::MmapMut;
use rayon::{prelude::*, ThreadPool};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::ops::{Deref, DerefMut};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

pub(crate) const MAGIC: &[u8; 8] = b"APKRPL04";
pub(crate) const TARGET: usize = 2 << 20;
pub(crate) const MAX_OUTPUT: usize = 8 << 20;
pub(crate) const MAX_PLAN: usize = 16 << 20;
pub(crate) const DEFAULT_BUDGET: usize = 32 << 20;
const HEADER: usize = 13;

/// Large packet buffers go directly back to the OS when an ordered write
/// completes. Per-thread allocator caches otherwise retain old packet sizes.
enum Buffer {
    Heap(Vec<u8>),
    Anonymous(MmapMut),
}
impl Buffer {
    fn new(len: usize) -> Result<Self> {
        if len < 128 << 10 {
            Ok(Self::Heap(vec![0; len]))
        } else {
            MmapMut::map_anon(len).map(Self::Anonymous)
        }
    }
}
impl Deref for Buffer {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Heap(b) => b,
            Self::Anonymous(b) => b,
        }
    }
}
impl DerefMut for Buffer {
    fn deref_mut(&mut self) -> &mut [u8] {
        match self {
            Self::Heap(b) => b,
            Self::Anonymous(b) => b,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Info {
    pub mode: u8,
    pub output: usize,
    pub plan: usize,
    pub compressed: usize,
}
impl Info {
    pub fn write(self, out: &mut Vec<u8>) {
        out.push(self.mode);
        for n in [self.output, self.plan, self.compressed] {
            out.extend_from_slice(&(n as u32).to_le_bytes());
        }
    }
    fn read(source: &mut impl Read, remaining: usize) -> Result<Self> {
        let mut h = [0; HEADER];
        source.read_exact(&mut h)?;
        let n = |i| u32::from_le_bytes(h[i..i + 4].try_into().unwrap()) as usize;
        let i = Self {
            mode: h[0],
            output: n(1),
            plan: n(5),
            compressed: n(9),
        };
        if i.output == 0
            || i.output > MAX_OUTPUT
            || i.output > remaining
            || i.plan == 0
            || i.plan > MAX_PLAN
            || i.compressed == 0
            || i.compressed > zstd::zstd_safe::compress_bound(i.plan.min(i.output))
        {
            return Err(invalid("invalid packet lengths"));
        }
        match i.mode {
            0 | 64..=67 if i.plan == i.output => (),
            1..=63 if i.plan >= format::TABLE_BYTES => {
                Filters::parse(i.mode)?;
            }
            _ => return Err(invalid("invalid packet encoding")),
        }
        Ok(i)
    }
    fn memory(self) -> usize {
        if self.mode == 0 {
            self.compressed + self.output
        } else {
            self.plan + self.compressed.max(self.output)
        }
    }
    fn validate(self, frame: &[u8]) -> Result<()> {
        global::validate_frame_header(frame, self.plan)?;
        if zstd::zstd_safe::find_frame_compressed_size(frame).ok() != Some(frame.len()) {
            return Err(invalid("packet must contain one complete frame"));
        }
        Ok(())
    }
    fn replay(self, body: &[u8], dst: &mut [u8]) -> Result<()> {
        match self.mode {
            0 => {
                dst.copy_from_slice(body);
                Ok(())
            }
            64..=67 => {
                shuffle(body, dst, self.mode, true);
                Ok(())
            }
            m => format::replay_plan(body, dst, Some(Filters::parse(m)?)),
        }
    }
    fn decode(self, frame: &[u8], dst: &mut [u8]) -> Result<()> {
        if self.mode == 0 {
            inflate_into(frame, dst)
        } else {
            let body = global::inflate(frame, self.plan)?;
            self.replay(&body, dst)
        }
    }
    fn decode_owned(self, frame: Buffer) -> Result<Buffer> {
        self.validate(&frame)?;
        let mut body = Buffer::new(self.plan)?;
        inflate_into(&frame, &mut body)?;
        drop(frame);
        if self.mode == 0 {
            return Ok(body);
        }
        let mut dst = Buffer::new(self.output)?;
        self.replay(&body, &mut dst)?;
        Ok(dst)
    }
}

fn inflate_into(frame: &[u8], dst: &mut [u8]) -> Result<()> {
    if zstd::bulk::decompress_to_buffer(frame, dst)? != dst.len() {
        return Err(invalid("incorrect decoded packet size"));
    }
    Ok(())
}

/// Permute byte positions only. A short last word/page participates normally.
pub(crate) fn shuffle(src: &[u8], dst: &mut [u8], mode: u8, inverse: bool) {
    let n = src.len();
    if mode <= 65 {
        let stride = if mode == 64 { 2 } else { 4 };
        let mut p = 0;
        for lane in 0..stride {
            for i in (lane..n).step_by(stride) {
                if inverse {
                    dst[i] = src[p];
                } else {
                    dst[p] = src[i];
                }
                p += 1;
            }
        }
    } else {
        let head = if mode == 66 { 16 } else { 64 };
        let mut h = 0;
        let mut t = n / 4096 * head + (n % 4096).min(head);
        for at in (0..n).step_by(4096) {
            let end = (at + 4096).min(n);
            let mid = (at + head).min(end);
            if inverse {
                dst[at..mid].copy_from_slice(&src[h..h + mid - at]);
                dst[mid..end].copy_from_slice(&src[t..t + end - mid]);
            } else {
                dst[h..h + mid - at].copy_from_slice(&src[at..mid]);
                dst[t..t + end - mid].copy_from_slice(&src[mid..end]);
            }
            h += mid - at;
            t += end - mid;
        }
    }
}

fn size_after_magic(src: &mut impl Read, limit: usize) -> Result<usize> {
    let mut b = [0; 8];
    src.read_exact(&mut b)?;
    let n = usize::try_from(u64::from_le_bytes(b))
        .map_err(|_| invalid("APK size is not addressable"))?;
    if n > limit {
        return Err(invalid("APK exceeds caller's output limit"));
    }
    Ok(n)
}

pub(crate) struct Archive<'a> {
    pub size: usize,
    frames: Vec<(Info, &'a [u8])>,
}
impl<'a> Archive<'a> {
    pub fn parse(wire: &'a [u8], limit: usize) -> Result<Self> {
        let mut src = wire
            .strip_prefix(MAGIC)
            .ok_or_else(|| invalid("bad packet archive magic"))?;
        let size = size_after_magic(&mut src, limit)?;
        let mut left = size;
        let mut frames = Vec::new();
        while left > 0 {
            let info = Info::read(&mut src, left)?;
            let (frame, tail) = src
                .split_at_checked(info.compressed)
                .ok_or_else(|| invalid("truncated packet frame"))?;
            info.validate(frame)?;
            frames.push((info, frame));
            src = tail;
            left -= info.output;
        }
        if !src.is_empty() {
            return Err(invalid("unexpected trailing packet data"));
        }
        Ok(Self { size, frames })
    }
    fn split<'b>(&self, mut out: &'b mut [u8]) -> Vec<&'b mut [u8]> {
        let mut chunks = Vec::with_capacity(self.frames.len());
        for (i, _) in &self.frames {
            let (dst, tail) = out.split_at_mut(i.output);
            chunks.push(dst);
            out = tail;
        }
        chunks
    }
    pub fn restore_into(&self, pool: &ThreadPool, out: &mut [u8]) -> Result<()> {
        if out.len() != self.size {
            return Err(invalid("destination size mismatch"));
        }
        let chunks = self.split(out);
        pool.install(|| {
            self.frames
                .par_iter()
                .zip(chunks)
                .try_for_each(|((i, src), dst)| i.decode(src, dst))
        })
    }
    pub fn profiled(&self, pool: &ThreadPool) -> Result<(Vec<u8>, RestoreProfile)> {
        let t = Instant::now();
        let bodies = pool.install(|| {
            self.frames
                .par_iter()
                .map(|(i, src)| global::inflate(src, i.plan))
                .collect::<Result<Vec<_>>>()
        })?;
        let zstd = t.elapsed();
        let t = Instant::now();
        let mut apk = vec![0; self.size];
        let chunks = self.split(&mut apk);
        pool.install(|| {
            self.frames
                .par_iter()
                .zip(bodies.par_iter())
                .zip(chunks)
                .try_for_each(|(((i, _), b), dst)| i.replay(b, dst))
        })?;
        Ok((
            apk,
            RestoreProfile {
                zstd,
                replay: t.elapsed(),
            },
        ))
    }
}

fn read_frame(source: &mut impl Read, info: Info) -> Result<Buffer> {
    let mut frame = Buffer::new(info.compressed)?;
    source.read_exact(&mut frame)?;
    Ok(frame)
}

struct Pending {
    bytes: usize,
    result: Receiver<Result<Buffer>>,
}
fn commit_front(
    pending: &mut VecDeque<Pending>,
    held: &mut usize,
    output: &mut impl Write,
    wait: bool,
) -> Result<bool> {
    let Some(job) = pending.front() else {
        return Ok(false);
    };
    let decoded = if wait {
        job.result.recv().map_err(io::Error::other)??
    } else {
        match job.result.try_recv() {
            Ok(result) => result?,
            Err(TryRecvError::Empty) => return Ok(false),
            Err(e) => return Err(io::Error::other(e)),
        }
    };
    *held -= job.bytes;
    pending.pop_front();
    output.write_all(&decoded)?;
    Ok(true)
}

/// Decode the first packet synchronously so a slow input cannot withhold the
/// first output. Afterward, overlap in-order I/O with bounded parallel workers.
/// The caller's Read and Write are both used exclusively on the calling thread.
pub(crate) fn restore_stream(
    pool: &ThreadPool,
    mut source: impl Read,
    mut destination: impl Write,
    limit: usize,
    budget: usize,
) -> Result<usize> {
    let size = size_after_magic(&mut source, limit)?;
    let mut remaining = size;
    let synchronous = pool.current_num_threads() == 1 || pool.current_thread_index().is_some();
    while remaining != 0 {
        let info = Info::read(&mut source, remaining)?;
        if info.memory() > budget {
            return Err(invalid("packet exceeds streaming buffer budget"));
        }
        destination.write_all(&info.decode_owned(read_frame(&mut source, info)?)?)?;
        remaining -= info.output;
        if !synchronous {
            break;
        }
    }
    if remaining != 0 {
        pool.in_place_scope_fifo(|scope| -> Result<()> {
            let mut pending = VecDeque::new();
            let mut held = 0;
            let window = pool.current_num_threads().saturating_mul(2).min(16);
            while remaining != 0 {
                let info = Info::read(&mut source, remaining)?;
                if info.memory() > budget {
                    return Err(invalid("packet exceeds streaming buffer budget"));
                }
                while !pending.is_empty()
                    && (pending.len() >= window || held + info.memory() > budget)
                {
                    commit_front(&mut pending, &mut held, &mut destination, true)?;
                }
                let frame = read_frame(&mut source, info)?;
                let (tx, rx) = mpsc::sync_channel(1);
                scope.spawn_fifo(move |_| {
                    let _ = tx.send(info.decode_owned(frame));
                });
                held += info.memory();
                remaining -= info.output;
                pending.push_back(Pending {
                    bytes: info.memory(),
                    result: rx,
                });
                while commit_front(&mut pending, &mut held, &mut destination, false)? {}
            }
            while commit_front(&mut pending, &mut held, &mut destination, true)? {}
            Ok(())
        })?;
    }
    crate::require_eof(&mut source)?;
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::shuffle;

    #[test]
    fn opaque_permutations_preserve_partial_words_and_pages() {
        let bytes: Vec<u8> = (0..8195).map(|n| (n * 31 + n / 256) as u8).collect();
        for n in [1, 2, 3, 4, 5, 15, 16, 63, 65, 4095, 4096, 4097, 8195] {
            for mode in 64..=67 {
                let mut sorted = vec![0; n];
                let mut restored = vec![0; n];
                shuffle(&bytes[..n], &mut sorted, mode, false);
                shuffle(&sorted, &mut restored, mode, true);
                assert_eq!(restored, bytes[..n]);
            }
        }
    }
}

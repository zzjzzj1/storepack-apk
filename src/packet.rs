//! Forward-only packets. Each frame and all information needed to replay it
//! precede the next packet; neither a seek nor a scratch file is needed.
use crate::bytes::{invalid, Result};
use crate::{format, global, stored, tokens::Filters, RestoreProfile};
use memmap2::MmapMut;
use rayon::{prelude::*, ThreadPool};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::ops::{Deref, DerefMut};
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

pub(crate) const MAGIC: &[u8; 8] = b"APKRPL04";
pub(crate) const MAGIC_V5: &[u8; 8] = b"APKRPL05";
pub(crate) const STORED: u8 = 68;
pub(crate) const STORED_CHUNK: usize = 32 << 20;
pub(crate) const TARGET: usize = 2 << 20;
pub(crate) const MAX_OUTPUT: usize = 8 << 20;
pub(crate) const MAX_PLAN: usize = 16 << 20;
pub(crate) const DEFAULT_BUDGET: usize = 40 << 20;
const HEADER: usize = 13;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Version {
    V4,
    V5,
}
pub(crate) fn version(wire: &[u8]) -> Option<Version> {
    match wire.get(..8)? {
        b"APKRPL04" => Some(Version::V4),
        b"APKRPL05" => Some(Version::V5),
        _ => None,
    }
}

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
    pub fn header_len(self) -> usize {
        if self.mode == STORED {
            17
        } else {
            HEADER
        }
    }
    pub fn write(self, out: &mut Vec<u8>) {
        out.push(self.mode);
        if self.mode == STORED {
            out.extend_from_slice(&(self.output as u64).to_le_bytes());
            out.extend_from_slice(&(self.compressed as u64).to_le_bytes());
            return;
        }
        for n in [self.output, self.plan, self.compressed] {
            out.extend_from_slice(&(n as u32).to_le_bytes());
        }
    }
    pub(super) fn read(source: &mut impl Read, remaining: usize, version: Version) -> Result<Self> {
        let mut h = [0; 17];
        source.read_exact(&mut h[..HEADER])?;
        if h[0] == STORED && version == Version::V5 {
            source.read_exact(&mut h[HEADER..])?;
            let length = |p: &[u8]| {
                usize::try_from(u64::from_le_bytes(p.try_into().unwrap()))
                    .map_err(|_| invalid("STORED frame length is not addressable"))
            };
            let output = length(&h[1..9])?;
            let compressed = length(&h[9..17])?;
            if output == 0
                || output > remaining
                || compressed == 0
                || compressed > zstd::zstd_safe::compress_bound(output)
            {
                return Err(invalid("invalid STORED frame lengths"));
            }
            return Ok(Self {
                mode: STORED,
                output,
                plan: output,
                compressed,
            });
        }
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
    pub(super) fn memory(self) -> usize {
        if self.mode == STORED {
            stored::IO_BYTES
        } else if self.mode == 0 {
            self.compressed + self.output
        } else {
            self.plan + self.compressed.max(self.output)
        }
    }
    fn validate(self, frame: &[u8]) -> Result<()> {
        if self.mode == STORED {
            stored::window_size(frame, self.output)?;
        } else {
            global::validate_frame_header(frame, self.plan)?;
        }
        if zstd::zstd_safe::find_frame_compressed_size(frame).ok() != Some(frame.len()) {
            return Err(invalid("packet must contain one complete frame"));
        }
        Ok(())
    }
    fn replay(self, body: &[u8], dst: &mut [u8]) -> Result<()> {
        match self.mode {
            0 | STORED => {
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
        if matches!(self.mode, 0 | STORED) {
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

    pub(super) fn transfer(
        self,
        source: &mut impl Read,
        destination: &mut impl Write,
    ) -> Result<()> {
        if self.mode == STORED {
            stored::decode(source, destination, self.output, self.compressed)
        } else {
            destination.write_all(&self.decode_owned(read_frame(source, self)?)?)
        }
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

pub(super) fn size_after_magic(src: &mut impl Read, limit: usize) -> Result<usize> {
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
        let version = version(wire).ok_or_else(|| invalid("bad packet archive magic"))?;
        let mut src = &wire[8..];
        let size = size_after_magic(&mut src, limit)?;
        let mut left = size;
        let mut frames = Vec::new();
        while left > 0 {
            let info = Info::read(&mut src, left, version)?;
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
        let mut apk = vec![0; self.size];
        let mut chunks = self.split(&mut apk);
        let t = Instant::now();
        let bodies = pool.install(|| {
            self.frames
                .par_iter()
                .zip(chunks.par_iter_mut())
                .map(|((i, src), dst)| {
                    if i.mode == STORED {
                        inflate_into(src, dst)?;
                        Ok(None)
                    } else {
                        global::inflate(src, i.plan).map(Some)
                    }
                })
                .collect::<Result<Vec<_>>>()
        })?;
        let zstd = t.elapsed();
        let t = Instant::now();
        pool.install(|| {
            self.frames
                .par_iter()
                .zip(bodies.par_iter())
                .zip(chunks)
                .try_for_each(|(((i, _), body), dst)| match body {
                    Some(b) => i.replay(b, dst),
                    None => Ok(()),
                })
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
    peak: usize,
    decoded: Option<Result<Buffer>>,
}

type FinishedPacket = (usize, Result<Buffer>);

#[derive(Default)]
struct OrderedPackets {
    pending: VecDeque<Pending>,
    first: usize,
    held: usize,
}

impl OrderedPackets {
    fn has_room(&self, peak: usize, budget: usize, max_jobs: usize) -> bool {
        self.pending.len() < max_jobs && peak <= budget - self.held
    }

    fn reserve(&mut self, peak: usize) -> usize {
        let sequence = self.first + self.pending.len();
        self.held += peak;
        self.pending.push_back(Pending {
            peak,
            decoded: None,
        });
        sequence
    }

    fn complete(&mut self, (sequence, decoded): FinishedPacket) {
        let packet = &mut self.pending[sequence - self.first];
        // decode_owned has dropped its input and scratch. Only the output is live.
        let retained = decoded.as_ref().map_or(0, |bytes| bytes.len());
        self.held -= packet.peak - retained;
        packet.decoded = Some(decoded);
    }

    fn collect(
        &mut self,
        finished: &Receiver<FinishedPacket>,
        output: &mut impl Write,
        wait: bool,
    ) -> Result<()> {
        if wait {
            self.complete(finished.recv().map_err(io::Error::other)?);
        }
        for packet in finished.try_iter() {
            self.complete(packet);
        }
        while let Some(decoded) = self.pending.front_mut().and_then(|p| p.decoded.take()) {
            let bytes = decoded?;
            output.write_all(&bytes)?;
            self.held -= bytes.len();
            self.pending.pop_front();
            self.first += 1;
        }
        Ok(())
    }
}

/// Decode the first packet synchronously so a slow input cannot withhold the
/// first output. Afterward, overlap in-order I/O with bounded parallel workers.
/// The caller's Read and Write are both used exclusively on the calling thread.
pub(crate) fn restore_stream(
    pool: &ThreadPool,
    version: Version,
    mut source: impl Read,
    mut destination: impl Write,
    limit: usize,
    budget: usize,
) -> Result<usize> {
    let size = size_after_magic(&mut source, limit)?;
    let mut remaining = size;
    let synchronous = pool.current_num_threads() == 1 || pool.current_thread_index().is_some();
    while remaining != 0 {
        let info = Info::read(&mut source, remaining, version)?;
        if info.memory() > budget {
            return Err(invalid("packet exceeds streaming buffer budget"));
        }
        info.transfer(&mut source, &mut destination)?;
        remaining -= info.output;
        if !synchronous {
            break;
        }
    }
    if remaining != 0 {
        let (sender, finished) = mpsc::channel();
        let sender = &sender;
        pool.in_place_scope_fifo(|scope| -> Result<()> {
            let mut packets = OrderedPackets::default();
            let max_jobs = pool.current_num_threads().saturating_mul(2).min(16);
            while remaining != 0 {
                let info = Info::read(&mut source, remaining, version)?;
                let peak = info.memory();
                if peak > budget {
                    return Err(invalid("packet exceeds streaming buffer budget"));
                }
                while !packets.pending.is_empty()
                    && (info.mode == STORED || !packets.has_room(peak, budget, max_jobs))
                {
                    packets.collect(&finished, &mut destination, true)?;
                }
                remaining -= info.output;
                if info.mode == STORED {
                    info.transfer(&mut source, &mut destination)?;
                    continue;
                }
                let sequence = packets.reserve(peak);
                let frame = read_frame(&mut source, info)?;
                scope.spawn_fifo(move |_| {
                    let result = std::panic::catch_unwind(|| info.decode_owned(frame));
                    match result {
                        Ok(decoded) => {
                            let _ = sender.send((sequence, decoded));
                        }
                        Err(panic) => {
                            // Wake the reader even if it is waiting for this last worker.
                            let _ = sender
                                .send((sequence, Err(io::Error::other("packet worker panicked"))));
                            std::panic::resume_unwind(panic);
                        }
                    }
                });
                packets.collect(&finished, &mut destination, false)?;
            }
            while !packets.pending.is_empty() {
                packets.collect(&finished, &mut destination, true)?;
            }
            Ok(())
        })?;
    }
    crate::require_eof(&mut source)?;
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::{shuffle, Buffer, OrderedPackets};
    use std::{io, sync::mpsc};

    #[test]
    fn a_later_packet_releases_scratch_before_the_first_packet_is_ready() {
        let (tx, rx) = mpsc::channel();
        let mut packets = OrderedPackets::default();
        let mut out = Vec::new();
        let [a, b, c, d] = [7, 8, 5, 8].map(|peak| packets.reserve(peak));
        assert!(!packets.has_room(8, 32, 8));

        tx.send((b, Ok(Buffer::Heap(b"BBB".to_vec())))).unwrap();
        packets.collect(&rx, &mut out, true).unwrap();
        assert!(out.is_empty());
        assert_eq!(packets.held, 23);
        assert!(packets.has_room(8, 32, 8));
        assert!(!packets.has_room(10, 32, 8)); // B's three output bytes still count.
        assert!(!packets.has_room(1, 32, 4)); // B also retains its queue slot.
        let e = packets.reserve(8);

        tx.send((a, Ok(Buffer::Heap(b"A".to_vec())))).unwrap();
        packets.collect(&rx, &mut out, true).unwrap();
        assert_eq!(out, b"ABBB");
        assert_eq!(packets.held, 5 + 8 + 8);
        for (sequence, byte) in [(e, b'E'), (d, b'D'), (c, b'C')] {
            tx.send((sequence, Ok(Buffer::Heap(vec![byte])))).unwrap();
        }
        packets.collect(&rx, &mut out, false).unwrap();
        assert_eq!(out, b"ABBBCDE");
        assert_eq!(packets.held, 0);
        assert!(packets.pending.is_empty());
    }

    #[test]
    fn out_of_order_decode_error_is_delivered_at_its_output_position() {
        let (tx, rx) = mpsc::channel();
        let mut packets = OrderedPackets::default();
        let mut out = Vec::new();
        let [a, b, c] = [8; 3].map(|peak| packets.reserve(peak));
        tx.send((b, Err(io::ErrorKind::InvalidData.into())))
            .unwrap();
        tx.send((c, Ok(Buffer::Heap(vec![b'C'])))).unwrap();
        packets.collect(&rx, &mut out, true).unwrap();
        assert!(out.is_empty());
        tx.send((a, Ok(Buffer::Heap(vec![b'A'])))).unwrap();
        let error = packets.collect(&rx, &mut out, true).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(out, b"A");
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn stored_lengths_above_four_gib_are_preserved() {
        use super::{Info, Version, STORED};
        let n = u32::MAX as usize + 100;
        let i = Info {
            mode: STORED,
            output: n,
            plan: n,
            compressed: n - 1,
        };
        let mut bytes = Vec::new();
        i.write(&mut bytes);
        let decoded = Info::read(&mut bytes.as_slice(), n, Version::V5).unwrap();
        assert_eq!((decoded.output, decoded.compressed), (n, n - 1));
        assert!(Info::read(&mut bytes.as_slice(), n - 1, Version::V5).is_err());
        assert!(Info::read(&mut bytes.as_slice(), n, Version::V4).is_err());
    }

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

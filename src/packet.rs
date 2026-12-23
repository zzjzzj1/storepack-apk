//! Forward-only packets. Each frame and all information needed to replay it
//! precede the next packet; neither a seek nor a scratch file is needed.
use crate::bytes::{invalid, Result};
use crate::{
    decode, deflate, format, stored, structured, tokens::Filters, RestoreProfile, MIN_BUFFER_BUDGET,
};
use memmap2::MmapMut;
use rayon::{prelude::*, ThreadPool};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::ops::{Deref, DerefMut};
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

pub(crate) mod o3;
pub(crate) mod records;
pub(crate) mod split;
pub(crate) mod streamed;

pub(crate) const MAGIC: &[u8; 8] = b"ZZJZZH01";
pub(crate) const ARCHIVE_HEADER: usize = MAGIC.len() + 8;

pub(crate) fn write_header(dst: &mut impl Write, output: u64) -> Result<()> {
    dst.write_all(MAGIC)?;
    dst.write_all(&output.to_le_bytes())
}

pub(crate) const STORED: u8 = 68;
pub(crate) const STRUCTURED: u8 = 69;
pub(crate) const PREDICTED: u8 = 70;
pub(crate) const STREAMED: u8 = 71;
pub(crate) const GROUPED: u8 = 72;
pub(crate) const STORED_CHUNK: usize = 32 << 20;
pub(crate) const TARGET: usize = 2 << 20;
pub(crate) const MAX_OUTPUT: usize = 8 << 20;
pub(crate) const MAX_PLAIN: usize = 12 << 20;
pub(crate) const MAX_PLAN: usize = 16 << 20;
const HEADER: usize = 13;
const PREDICTED_HEADER: usize = 21;
const STREAM_HEADER: usize = 25;

/// The archive has no global O2 flag. Detect structured frames while reading
/// their headers, without a pre-scan or buffering the input. Each restore uses
/// its own copy so a reused Codec cannot carry a larger budget into another APK.
#[derive(Clone, Copy)]
pub(crate) enum Budget {
    Auto,
    Fixed(usize),
}

impl Budget {
    pub(crate) fn for_mode(&mut self, mode: u8) -> usize {
        if let Self::Fixed(bytes) = *self {
            return bytes;
        }
        let bytes = match mode {
            GROUPED => o3::DEFAULT_BUDGET,
            STRUCTURED | PREDICTED | STREAMED => 100 << 20,
            _ => return 40 << 20,
        };
        *self = Self::Fixed(bytes);
        bytes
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
            Ok(Self::Heap(decode::buffer(len)?))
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
    /// Plaintext scratch for a predicted DEFLATE fragment only.
    pub plain: usize,
    /// Number of leading plan bytes needed after undoing the structured transform.
    pub corrections: usize,
}
impl Info {
    pub fn header_len(self) -> usize {
        match self.mode {
            STORED => 17,
            PREDICTED => PREDICTED_HEADER,
            STREAMED | GROUPED => STREAM_HEADER,
            _ => HEADER,
        }
    }
    pub fn write(self, out: &mut Vec<u8>) {
        out.push(self.mode);
        if self.streaming() {
            out.extend_from_slice(&(self.output as u64).to_le_bytes());
            if self.mode != STORED {
                out.extend_from_slice(&(self.plan as u64).to_le_bytes());
            }
            out.extend_from_slice(&(self.compressed as u64).to_le_bytes());
            return;
        }
        for n in [self.output, self.plan, self.compressed] {
            out.extend_from_slice(&(n as u32).to_le_bytes());
        }
        if self.mode == PREDICTED {
            out.extend_from_slice(&(self.plain as u32).to_le_bytes());
            out.extend_from_slice(&(self.corrections as u32).to_le_bytes());
        }
    }
    fn read(source: &mut impl Read, remaining: usize) -> Result<Self> {
        let mut h = [0; STREAM_HEADER];
        source.read_exact(&mut h[..HEADER])?;
        if h[0] == crate::o4::MODE {
            return Err(invalid("O4 requires positioned file output"));
        }
        if matches!(h[0], STORED | STREAMED | GROUPED) {
            let size = if h[0] == STORED { 17 } else { STREAM_HEADER };
            source.read_exact(&mut h[HEADER..size])?;
            let length = |p: &[u8]| {
                usize::try_from(u64::from_le_bytes(p.try_into().unwrap()))
                    .map_err(|_| invalid("streaming frame length is not addressable"))
            };
            let output = length(&h[1..9])?;
            let plan = if h[0] == STORED {
                output
            } else {
                length(&h[9..17])?
            };
            let compressed = length(&h[size - 8..size])?;
            if output == 0
                || output > remaining
                || plan == 0
                || compressed == 0
                || compressed > zstd::zstd_safe::compress_bound(plan)
            {
                return Err(invalid("invalid streaming frame lengths"));
            }
            return Ok(Self {
                mode: h[0],
                output,
                plan,
                compressed,
                plain: 0,
                corrections: 0,
            });
        }
        if h[0] == PREDICTED {
            source.read_exact(&mut h[HEADER..PREDICTED_HEADER])?;
        }
        let n = |i| u32::from_le_bytes(h[i..i + 4].try_into().unwrap()) as usize;
        let i = Self {
            mode: h[0],
            output: n(1),
            plan: n(5),
            compressed: n(9),
            plain: n(13),
            corrections: n(17),
        };
        let bound = if matches!(i.mode, STRUCTURED | PREDICTED) {
            i.plan
        } else {
            i.plan.min(i.output)
        };
        if i.compressed == 0 || i.compressed > zstd::zstd_safe::compress_bound(bound) {
            return Err(invalid("invalid packet lengths"));
        }
        i.validate_record(remaining)?;
        Ok(i)
    }
    // Also applies to an uncompressed record in a grouped frame. No outer
    // streaming mode is a valid inner record.
    fn validate_record(self, remaining: usize) -> Result<()> {
        let i = self;
        if i.output == 0
            || i.output > i.output_limit()
            || i.output > remaining
            || i.plan == 0
            || i.plan > MAX_PLAN
        {
            return Err(invalid("invalid packet lengths"));
        }
        match i.mode {
            0 | 64..=67 if i.plan == i.output => (),
            STRUCTURED | PREDICTED if i.fits_structured() => (),
            1..=63 if i.plan >= format::TABLE_BYTES => {
                Filters::parse(i.mode)?;
            }
            _ => return Err(invalid("invalid packet encoding")),
        }
        Ok(())
    }
    fn streaming(self) -> bool {
        matches!(self.mode, STORED | STREAMED | GROUPED)
    }
    fn output_limit(self) -> usize {
        if self.mode == STRUCTURED {
            MAX_PLAIN
        } else {
            MAX_OUTPUT
        }
    }
    pub fn fits_structured(self) -> bool {
        self.output > 0
            && self.output <= self.output_limit()
            && self.corrections <= self.plan
            && (self.mode != PREDICTED || self.corrections > 0)
            && self.plan > 0
            && self.plan <= MAX_PLAN
            && self.plain <= MAX_PLAIN
            && self.memory() <= MIN_BUFFER_BUDGET
    }
    pub(super) fn memory(self) -> usize {
        if self.mode == STORED {
            stored::IO_BYTES
        } else if self.mode == STREAMED {
            streamed::RESERVATION
        } else if self.mode == 0 {
            self.compressed + self.output
        } else if self.mode == STRUCTURED {
            self.plan + self.compressed.max(self.output + structured::SCRATCH)
        } else if self.mode == PREDICTED {
            // These three peaks correspond to decode_owned below. In
            // particular the DEX plan and APK output never coexist.
            let inflate = self.plan + self.compressed;
            let transform = self.plan + self.plain + self.corrections.max(structured::SCRATCH);
            let emit = self.plain + self.corrections + self.output + deflate::predict::TABLE_BYTES;
            inflate.max(transform).max(emit)
        } else {
            self.plan + self.compressed.max(self.output)
        }
    }
    fn validate_prefix(self, prefix: &[u8]) -> Result<()> {
        if self.streaming() {
            let window = stored::window_size(prefix, self.plan)?;
            if self.mode == STREAMED && window > 1 << streamed::WINDOW_LOG {
                return Err(invalid("oversized structured window"));
            }
            if self.mode == GROUPED && window > 1 << o3::WINDOW_LOG {
                return Err(invalid("oversized O3 window"));
            }
        } else {
            decode::validate_frame_header(prefix, self.plan)?;
        }
        Ok(())
    }
    fn validate(self, frame: &[u8]) -> Result<()> {
        self.validate_prefix(frame)?;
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
            STRUCTURED => structured::restore(body, dst),
            PREDICTED => {
                let mut plain = Buffer::new(self.plain)?;
                let (corrections, layout) = body.split_at(self.corrections);
                structured::restore(layout, &mut plain)?;
                deflate::predict::replay::<false>(corrections, &plain, dst)
            }
            m => format::replay_plan(body, dst, Filters::parse(m)?),
        }
    }
    fn decode(self, mut frame: &[u8], mut dst: &mut [u8]) -> Result<()> {
        if self.mode == STREAMED {
            self.transfer(&mut frame, &mut dst)
        } else if matches!(self.mode, 0 | STORED) {
            inflate_into(frame, dst)
        } else {
            let body = decode::inflate(frame, self.plan)?;
            self.replay(&body, dst)
        }
    }
    fn decode_owned<const DUAL: bool>(self, frame: Buffer) -> Result<Buffer> {
        self.validate(&frame)?;
        let mut body = Buffer::new(self.plan)?;
        inflate_into(&frame, &mut body)?;
        drop(frame);
        self.replay_owned::<DUAL>(body)
    }
    fn replay_owned<const DUAL: bool>(self, body: Buffer) -> Result<Buffer> {
        if self.mode == 0 {
            return Ok(body);
        }
        if self.mode == PREDICTED {
            let mut plain = Buffer::new(self.plain)?;
            structured::restore(&body[self.corrections..], &mut plain)?;
            let mut corrections = Buffer::new(self.corrections)?;
            corrections.copy_from_slice(&body[..self.corrections]);
            drop(body);
            let mut dst = Buffer::new(self.output)?;
            deflate::predict::replay::<DUAL>(&corrections, &plain, &mut dst)?;
            return Ok(dst);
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
        self.transfer_inner::<false>(source, destination)
    }

    // Only the server uses DUAL for checking an intermediate O3 candidate.
    // On the wire the second predictor is exclusive to mode 72.
    pub(super) fn transfer_inner<const DUAL: bool>(
        self,
        source: &mut impl Read,
        destination: &mut impl Write,
    ) -> Result<()> {
        if self.mode == STORED {
            stored::decode(source, destination, self.output, self.compressed)
        } else if self.mode == STREAMED {
            records::restore_serial::<DUAL>(self, source, destination)
        } else if self.mode == GROUPED {
            Err(invalid("O3 requires a bounded record reader"))
        } else {
            destination.write_all(&self.decode_owned::<DUAL>(read_frame(source, self)?)?)
        }
    }
}

fn inflate_into(frame: &[u8], dst: &mut [u8]) -> Result<()> {
    if decode::context()?
        .decompress(dst, frame)
        .map_err(decode::zstd_error)?
        != dst.len()
    {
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

/// All entry points check the same fixed magic before trusting the size.
pub(super) fn read_header(src: &mut impl Read, limit: usize) -> Result<usize> {
    let mut b = [0; 8];
    src.read_exact(&mut b)?;
    if &b != MAGIC {
        return Err(invalid("invalid StorePack archive magic"));
    }
    src.read_exact(&mut b)?;
    let n = usize::try_from(u64::from_le_bytes(b))
        .map_err(|_| invalid("APK size is not addressable"))?;
    if n > limit {
        return Err(invalid("APK exceeds caller's output limit"));
    }
    Ok(n)
}

/// The first frame determines the framing of an archive or standalone part.
/// Ordinary frames can mix O1 and O2 records. Grouped frames must occupy
/// the entire archive, so the decoder can choose one schedule up front.
pub(super) struct Headers {
    remaining: usize,
    grouped: Option<bool>,
}
impl Headers {
    pub(super) fn new(size: usize) -> Self {
        Self {
            remaining: size,
            grouped: None,
        }
    }

    pub(super) fn next(&mut self, source: &mut impl Read) -> Result<Option<Info>> {
        if self.remaining == 0 {
            return Ok(None);
        }
        let info = Info::read(source, self.remaining)?;
        let grouped = info.mode == GROUPED;
        if *self.grouped.get_or_insert(grouped) != grouped {
            return Err(invalid("cannot mix grouped and ordinary frames"));
        }
        self.remaining -= info.output;
        Ok(Some(info))
    }
}

pub(crate) struct Archive<'a> {
    pub size: usize,
    frames: Vec<(Info, &'a [u8])>,
}
impl<'a> Archive<'a> {
    pub fn parse(wire: &'a [u8], limit: usize) -> Result<Self> {
        let mut src = wire;
        let size = read_header(&mut src, limit)?;
        let mut headers = Headers::new(size);
        let mut frames = Vec::new();
        while let Some(info) = headers.next(&mut src)? {
            let (frame, tail) = src
                .split_at_checked(info.compressed)
                .ok_or_else(|| invalid("truncated packet frame"))?;
            info.validate(frame)?;
            frames.push((info, frame));
            src = tail;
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
    fn grouped(&self) -> bool {
        self.frames.first().is_some_and(|(i, _)| i.mode == GROUPED)
    }
    pub fn restore_into(
        &self,
        pool: &ThreadPool,
        mut policy: Budget,
        mut out: &mut [u8],
    ) -> Result<()> {
        if out.len() != self.size {
            return Err(invalid("destination size mismatch"));
        }
        if self.grouped() {
            // A single decoder at a time, even with a memory-mapped destination.
            for &(info, mut frame) in &self.frames {
                records::restore_ordered(
                    pool,
                    info,
                    &mut frame,
                    &mut out,
                    policy.for_mode(GROUPED),
                )?;
            }
            return Ok(());
        }
        let chunks = self.split(out);
        pool.install(|| {
            self.frames
                .par_iter()
                .zip(chunks)
                .try_for_each(|((i, src), dst)| i.decode(src, dst))
        })
    }
    pub fn profiled(&self, pool: &ThreadPool, policy: Budget) -> Result<(Vec<u8>, RestoreProfile)> {
        let mut apk = decode::buffer(self.size)?;
        if self.grouped() {
            let t = Instant::now();
            self.restore_into(pool, policy, &mut apk)?;
            return Ok((
                apk,
                RestoreProfile {
                    zstd: t.elapsed(),
                    replay: std::time::Duration::ZERO,
                },
            ));
        }
        let mut chunks = self.split(&mut apk);
        let t = Instant::now();
        let bodies = pool.install(|| {
            self.frames
                .par_iter()
                .zip(chunks.par_iter_mut())
                .map(|((i, src), dst)| {
                    if i.streaming() {
                        i.decode(src, dst)?;
                        Ok(None)
                    } else {
                        decode::inflate(src, i.plan).map(Some)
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

// A panic must also wake a reader waiting for its final outstanding packet.
fn run_worker(
    sender: &mpsc::Sender<FinishedPacket>,
    sequence: usize,
    run: impl FnOnce() -> Result<Buffer> + std::panic::UnwindSafe,
) {
    match std::panic::catch_unwind(run) {
        Ok(decoded) => {
            let _ = sender.send((sequence, decoded));
        }
        Err(panic) => {
            let _ = sender.send((sequence, Err(io::Error::other("packet worker panicked"))));
            std::panic::resume_unwind(panic);
        }
    }
}

#[derive(Default)]
struct OrderedPackets {
    pending: VecDeque<Pending>,
    first: usize,
    held: usize,
}

impl OrderedPackets {
    fn new(max_jobs: usize) -> Result<Self> {
        let mut packets = Self::default();
        packets
            .pending
            .try_reserve_exact(max_jobs)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        Ok(packets)
    }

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
    mut source: impl Read,
    mut destination: impl Write,
    limit: usize,
    mut policy: Budget,
) -> Result<usize> {
    let size = read_header(&mut source, limit)?;
    let mut headers = Headers::new(size);
    let synchronous = pool.current_num_threads() == 1 || pool.current_thread_index().is_some();
    while let Some(info) = headers.next(&mut source)? {
        if matches!(info.mode, GROUPED | STREAMED) {
            records::restore_ordered(
                pool,
                info,
                &mut source,
                &mut destination,
                policy.for_mode(info.mode),
            )?;
            continue;
        }
        if info.memory() > policy.for_mode(info.mode) {
            return Err(invalid("packet exceeds streaming buffer budget"));
        }
        info.transfer(&mut source, &mut destination)?;
        if !synchronous {
            break;
        }
    }
    if headers.remaining != 0 {
        let (sender, finished) = mpsc::channel();
        let sender = &sender;
        pool.in_place_scope_fifo(|scope| -> Result<()> {
            let max_jobs = pool.current_num_threads().saturating_mul(2).min(16);
            let mut packets = OrderedPackets::new(max_jobs)?;
            while let Some(info) = headers.next(&mut source)? {
                let budget = policy.for_mode(info.mode);
                let peak = info.memory();
                if peak > budget {
                    return Err(invalid("packet exceeds streaming buffer budget"));
                }
                while !packets.pending.is_empty()
                    && (info.streaming() || !packets.has_room(peak, budget, max_jobs))
                {
                    packets.collect(&finished, &mut destination, true)?;
                }
                if info.mode == STREAMED {
                    records::restore_ordered(pool, info, &mut source, &mut destination, budget)?;
                    continue;
                }
                if info.mode == STORED {
                    info.transfer(&mut source, &mut destination)?;
                    continue;
                }
                let sequence = packets.reserve(peak);
                let frame = read_frame(&mut source, info)?;
                scope.spawn_fifo(move |_| {
                    run_worker(sender, sequence, || info.decode_owned::<false>(frame))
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
    use super::{shuffle, Budget, Buffer, OrderedPackets, PREDICTED, STORED, STREAMED, STRUCTURED};
    use std::{io, sync::mpsc};

    #[test]
    fn all_o2_modes_raise_only_the_automatic_budget() {
        for structured in [STRUCTURED, PREDICTED, STREAMED] {
            let mut auto = Budget::Auto;
            for mode in 0..=STORED {
                assert_eq!(auto.for_mode(mode), 40 << 20);
            }
            assert_eq!(auto.for_mode(structured), 100 << 20);
            assert_eq!(auto.for_mode(STORED), 100 << 20);
            assert_eq!(auto.for_mode(0), 100 << 20);
            for mib in [25, 40, 80, 100, 128] {
                let mut fixed = Budget::Fixed(mib << 20);
                for mode in [0, structured, STORED, PREDICTED] {
                    assert_eq!(fixed.for_mode(mode), mib << 20);
                }
            }
        }
    }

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

    #[test]
    fn all_eight_slot_completion_orders_write_only_the_ready_prefix() {
        // Four workers can queue eight jobs. Test the actual completion path
        // without depending on thread sleeps to produce a particular order.
        fn permute(order: &mut [usize; 8], at: usize) {
            if at < order.len() {
                for i in at..order.len() {
                    order.swap(at, i);
                    permute(order, at + 1);
                    order.swap(at, i);
                }
                return;
            }
            let (tx, rx) = mpsc::channel();
            let mut queue = OrderedPackets::new(8).unwrap();
            let mut out = Vec::new();
            let mut done = [false; 8];
            for i in 0..8 {
                assert_eq!(queue.reserve(i + 2), i);
            }
            for &id in order.iter() {
                tx.send((id, Ok(Buffer::Heap(vec![id as u8])))).unwrap();
                queue.collect(&rx, &mut out, true).unwrap();
                done[id] = true;
                let prefix = done.iter().take_while(|&&ready| ready).count();
                assert_eq!(out, &b"\x00\x01\x02\x03\x04\x05\x06\x07"[..prefix]);
                let held = (prefix..8).map(|i| if done[i] { 1 } else { i + 2 });
                assert_eq!(queue.held, held.sum::<usize>());
                assert_eq!(queue.pending.len(), 8 - prefix);
            }
        }
        permute(&mut [0, 1, 2, 3, 4, 5, 6, 7], 0);
    }

    #[test]
    fn panicking_worker_wakes_receiver_before_unwinding() {
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| super::run_worker(&tx, 7, || panic!("test worker")));
            let (id, result) = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            assert_eq!(id, 7);
            assert_eq!(result.err().unwrap().kind(), io::ErrorKind::Other);
            assert!(worker.join().is_err());
        });
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn stored_lengths_above_four_gib_are_preserved() {
        use super::{Info, STORED};
        let n = u32::MAX as usize + 100;
        let i = Info {
            mode: STORED,
            output: n,
            plan: n,
            compressed: n - 1,
            plain: 0,
            corrections: 0,
        };
        let mut bytes = Vec::new();
        i.write(&mut bytes);
        let decoded = Info::read(&mut bytes.as_slice(), n).unwrap();
        assert_eq!((decoded.output, decoded.compressed), (n, n - 1));
        assert!(Info::read(&mut bytes.as_slice(), n - 1).is_err());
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

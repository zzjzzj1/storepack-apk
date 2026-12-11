//! Lossless APK transport with bounded streaming packets of sorted DEFLATE tokens.
//! Keep a `Codec` to reuse its worker pool across files. Restore takes a caller-supplied
//! output limit and checks the archive structure and Zstd frames.
mod bytes;
mod deflate;
mod ffi;
#[cfg(unix)]
mod file_restore;
mod format;
mod global;
mod huffman;
mod packet;
mod packet_encode;
mod stored;
mod tokens;
mod zip;

use bytes::{invalid, Result};
use format::{Archive, Directory, Payload};
use rayon::prelude::*;
use std::{
    io::{self, Read},
    time::{Duration, Instant},
};

pub struct Codec {
    pool: rayon::ThreadPool,
    stream_budget: usize,
}

/// Server-side choices. The number of decoding workers is chosen by the client.
#[derive(Debug, Clone, Copy)]
pub struct PackOptions {
    pub level: i32,
    /// Split ZIP STORED entries larger than 8 MiB at 32 MiB boundaries.
    /// With false, each such entry uses a single Zstd frame.
    pub chunk_stored: bool,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            level: 19,
            chunk_stored: true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PackStats {
    pub groups: usize,
    pub deflate_entries: usize,
    pub transformed_entries: usize,
    pub plan_bytes: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct RestoreProfile {
    /// Wall time for Zstd decoding, measured separately from replay.
    pub zstd: Duration,
    /// Wall time for replaying the decoded groups into the destination.
    pub replay: Duration,
}

impl Codec {
    /// A zero thread count selects four workers. The default restore budget is 40 MiB.
    pub fn new(threads: usize) -> io::Result<Self> {
        Self::with_stream_budget(threads, packet::DEFAULT_BUDGET)
    }
    /// Create a server-side encoder pool. Zero lets Rayon select the worker count.
    pub fn for_packing(threads: usize) -> io::Result<Self> {
        Self::build(threads, packet::DEFAULT_BUDGET)
    }
    /// Limit shared in-flight packet buffers in bytes. A STORED frame uses
    /// 256 KiB of I/O buffers plus its Zstd window (at most 128 MiB).
    /// File restore also accounts for windows when scheduling concurrent jobs.
    pub fn with_stream_budget(threads: usize, stream_budget: usize) -> io::Result<Self> {
        Self::build(if threads == 0 { 4 } else { threads }, stream_budget)
    }

    fn build(threads: usize, stream_budget: usize) -> io::Result<Self> {
        if stream_budget == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "zero streaming buffer budget",
            ));
        }
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .map_err(io::Error::other)?;
        Ok(Self {
            pool,
            stream_budget,
        })
    }
    pub fn threads(&self) -> usize {
        self.pool.current_num_threads()
    }

    /// Pack using the default STORED policy and the supplied Zstd level.
    pub fn pack(&self, apk: &[u8], level: i32) -> Result<(Vec<u8>, PackStats)> {
        self.pack_with_options(
            apk,
            PackOptions {
                level,
                ..PackOptions::default()
            },
        )
    }

    /// Compress large ZIP STORED payloads in independent 32 MiB frames (true)
    /// or one continuous Zstd frame per entry (false).
    pub fn pack_with_options(
        &self,
        apk: &[u8],
        options: PackOptions,
    ) -> Result<(Vec<u8>, PackStats)> {
        if !zstd::compression_level_range().contains(&options.level) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported Zstd level",
            ));
        }
        packet_encode::pack(apk, options.level, options.chunk_stored, &self.pool)
    }

    /// Inflate the columns and replay groups into disjoint APK slices.
    pub fn restore(&self, wire: &[u8], max_apk_bytes: usize) -> Result<Vec<u8>> {
        if packet::version(wire).is_some() {
            let archive = packet::Archive::parse(wire, max_apk_bytes)?;
            let mut out = vec![0; archive.size];
            archive.restore_into(&self.pool, &mut out)?;
            return Ok(out);
        }
        let archive = Archive::parse(wire, max_apk_bytes)?;
        let mut apk = vec![0; archive.directory.size];
        self.restore_parsed(&archive, &mut apk)?;
        Ok(apk)
    }

    /// Use an existing output allocation or a writable memory map. On error the
    /// buffer may be partially written and must not be published.
    pub fn restore_into(&self, wire: &[u8], destination: &mut [u8]) -> Result<()> {
        if packet::version(wire).is_some() {
            return packet::Archive::parse(wire, destination.len())?
                .restore_into(&self.pool, destination);
        }
        let archive = Archive::parse(wire, destination.len())?;
        if archive.directory.size != destination.len() {
            return Err(invalid("destination size mismatch"));
        }
        self.restore_parsed(&archive, destination)
    }
    fn restore_parsed(&self, archive: &Archive<'_>, apk: &mut [u8]) -> Result<()> {
        match &archive.payload {
            Payload::Global(frame) => {
                self.restore_global(&archive.directory, frame, apk)?;
            }
            Payload::Independent(frames) => {
                let chunks = archive.directory.split(apk);
                self.pool.install(|| {
                    frames.par_iter().zip(chunks).try_for_each(|(frame, dst)| {
                        let plan = frame.inflate()?;
                        format::replay(&plan, dst)
                    })
                })?;
            }
        }
        Ok(())
    }
    fn restore_global(
        &self,
        directory: &Directory,
        frame: &[u8],
        apk: &mut [u8],
    ) -> Result<(Duration, Duration)> {
        let start = Instant::now();
        let body = global::inflate(frame, directory.plan_bytes)?;
        let zstd = start.elapsed();
        let start = Instant::now();
        global::replay(&self.pool, directory, &body, apk)?;
        Ok((zstd, start.elapsed()))
    }

    /// Restore in order, from any reader to any writer. V4 and v5 use bounded I/O
    /// buffers and no scratch file. The caller retains a partial destination
    /// on error; the CLI renames its output only on success.
    pub fn restore_stream(
        &self,
        mut source: impl io::Read,
        mut destination: impl io::Write,
        max_apk_bytes: usize,
    ) -> Result<usize> {
        let mut magic = [0; 8];
        source.read_exact(&mut magic)?;
        if let Some(version) = packet::version(&magic) {
            return packet::restore_stream(
                &self.pool,
                version,
                source,
                destination,
                max_apk_bytes,
                self.stream_budget,
            );
        }
        let mut source = io::Read::chain(magic.as_slice(), source);
        let directory = format::Directory::read(&mut source, max_apk_bytes)?;
        if directory.global {
            global::restore_stream(&self.pool, &directory, source, &mut destination)?;
            return Ok(directory.size);
        }
        let mut pending = directory.groups.as_slice();
        while !pending.is_empty() {
            let count = format::batch_len(pending, self.threads());
            let (batch, tail) = pending.split_at(count);
            let mut inputs = Vec::with_capacity(count);
            for &info in batch {
                let mut compressed = vec![0; info.compressed];
                source.read_exact(&mut compressed)?;
                inputs.push((info, compressed));
            }
            let decoded = self.pool.install(|| {
                inputs
                    .into_par_iter()
                    .map(|(info, frame)| {
                        let plan = info.inflate(&frame)?;
                        drop(frame);
                        let mut dst = vec![0; info.output];
                        format::replay(&plan, &mut dst)?;
                        Ok(dst)
                    })
                    .collect::<Result<Vec<_>>>()
            })?;
            for group in decoded {
                destination.write_all(&group)?;
            }
            pending = tail;
        }
        require_eof(&mut source)?;
        Ok(directory.size)
    }

    /// Benchmark variant: separate wall clocks for inflation and replay. This
    /// intentionally retains all intermediate groups until the replay phase.
    pub fn restore_profiled(
        &self,
        wire: &[u8],
        max_apk_bytes: usize,
    ) -> Result<(Vec<u8>, RestoreProfile)> {
        if packet::version(wire).is_some() {
            return packet::Archive::parse(wire, max_apk_bytes)?.profiled(&self.pool);
        }
        let archive = Archive::parse(wire, max_apk_bytes)?;
        let mut apk = vec![0; archive.directory.size];
        let (zstd, replay) = match &archive.payload {
            Payload::Global(frame) => self.restore_global(&archive.directory, frame, &mut apk)?,
            Payload::Independent(frames) => {
                let t = Instant::now();
                let plans = self.pool.install(|| {
                    frames
                        .par_iter()
                        .map(|f| f.inflate())
                        .collect::<Result<Vec<_>>>()
                })?;
                let zstd = t.elapsed();
                let t = Instant::now();
                let chunks = archive.directory.split(&mut apk);
                self.pool.install(|| {
                    plans
                        .par_iter()
                        .zip(chunks)
                        .try_for_each(|(p, dst)| format::replay(p, dst))
                })?;
                (zstd, t.elapsed())
            }
        };
        Ok((apk, RestoreProfile { zstd, replay }))
    }
}
fn require_eof(source: &mut impl io::Read) -> Result<()> {
    loop {
        match source.read(&mut [0; 1]) {
            Ok(0) => return Ok(()),
            Ok(_) => return Err(invalid("unexpected trailing data")),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Codec;

    #[test]
    fn restore_defaults_and_explicit_limits() {
        let defaults = Codec::new(0).unwrap();
        assert_eq!(defaults.threads(), 4);
        assert_eq!(defaults.stream_budget, 40 << 20);

        let custom = Codec::with_stream_budget(2, 16 << 20).unwrap();
        assert_eq!(custom.threads(), 2);
        assert_eq!(custom.stream_budget, 16 << 20);
        assert_eq!(Codec::with_stream_budget(0, 16 << 20).unwrap().threads(), 4);
        assert!(Codec::with_stream_budget(4, 0).is_err());
        assert_eq!(Codec::for_packing(2).unwrap().threads(), 2);
    }
}

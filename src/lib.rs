//! Lossless APK transport with bounded streaming packets of sorted DEFLATE tokens.
//! Keep a `Codec` to reuse its worker pool across files. Restore takes a caller-supplied
//! output limit and checks the archive structure and Zstd frames.
mod bytes;
mod decode;
mod deflate;
mod ffi;
#[cfg(unix)]
mod file_restore;
mod format;
mod huffman;
mod o4;
mod packet;
mod packet_encode;
mod stored;
mod structured;
mod tokens;
mod zip;

use bytes::{invalid, Result};
use std::{io, time::Duration};

#[cfg(unix)]
pub use file_restore::O4Session;
pub use o4::{O4Group, O4Index, O4Layout, O4Options, O4Part, O4_BUFFER_BUDGET};
pub use packet::split::{plan_split, plan_split_auto, SplitPart};

/// Smallest supported in-flight packet budget, in bytes. This covers a 16 MiB
/// plan plus the Zstd compression bound of an 8 MiB APK output packet.
pub const MIN_BUFFER_BUDGET: usize = 25 << 20;

pub struct Codec {
    pool: rayon::ThreadPool,
    stream_budget: packet::Budget,
}

/// Server compression policy. A decoder selects the inverse per packet.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Optimization {
    /// Keep the original LZ77 decisions in columns.
    #[default]
    O1,
    /// Also transform DEX and AArch64 ELF contents, with exact DEFLATE replay.
    O2,
    /// Compare two predictors and share a Zstd history across adjacent plans.
    O3,
}

/// Server-side settings for grouped frames. Each frame is independently
/// downloadable and starts with an empty history. The restored byte target
/// is approximate because a replay record cannot be split.
#[derive(Debug, Clone, Copy)]
pub struct O3Options {
    pub level: i32,
    /// None requests one Zstd frame for the entire APK.
    pub frame_bytes: Option<usize>,
}

impl Default for O3Options {
    fn default() -> Self {
        Self {
            level: 22,
            frame_bytes: Some(128 << 20),
        }
    }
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
    /// Entries encoded using the structured representation, including STORED.
    pub structured_entries: usize,
    pub structured_stored_entries: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct RestoreProfile {
    /// Wall time for Zstd decoding. This includes all work on streaming
    /// frames, where decoding and replay are interleaved.
    pub zstd: Duration,
    /// Wall time for replaying separately buffered groups into the destination.
    pub replay: Duration,
}

impl Codec {
    /// Zero selects four workers. The budget starts at 40 MiB per restore and
    /// grows to 100 MiB on the first structured O2 frame or 133 MiB for O3.
    pub fn new(threads: usize) -> io::Result<Self> {
        Self::build(if threads == 0 { 4 } else { threads }, packet::Budget::Auto)
    }
    /// Create a server-side encoder pool. Zero lets Rayon select the worker count.
    pub fn for_packing(threads: usize) -> io::Result<Self> {
        Self::build(threads, packet::Budget::Auto)
    }
    /// Fix the shared in-flight packet budget (minimum 25 MiB).
    /// Smaller budgets return `InvalidInput` before any workers start. A STORED frame uses
    /// 256 KiB of I/O buffers plus its Zstd window (at most 128 MiB).
    /// File restore also accounts for windows when scheduling concurrent jobs.
    /// O3 charges its window, 1 MiB of decoder overhead and live records to
    /// this budget. A budget too small for even one O3 record fails on read.
    pub fn with_stream_budget(threads: usize, stream_budget: usize) -> io::Result<Self> {
        if stream_budget < MIN_BUFFER_BUDGET {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "streaming buffer budget must be at least 25 MiB",
            ));
        }
        Self::build(
            if threads == 0 { 4 } else { threads },
            packet::Budget::Fixed(stream_budget),
        )
    }

    fn build(threads: usize, stream_budget: packet::Budget) -> io::Result<Self> {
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
        self.pack_with_optimization(apk, options, Optimization::O1)
    }

    /// Select a compression policy. O3 uses the supplied level and default
    /// grouping. Use `pack_o3` for level 22 defaults or custom boundaries.
    pub fn pack_with_optimization(
        &self,
        apk: &[u8],
        options: PackOptions,
        optimization: Optimization,
    ) -> Result<(Vec<u8>, PackStats)> {
        if optimization == Optimization::O3 {
            if !options.chunk_stored {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "O3 uses frame_bytes instead of disabling STORED chunking",
                ));
            }
            return self.pack_o3(
                apk,
                O3Options {
                    level: options.level,
                    ..O3Options::default()
                },
            );
        }
        check_level(options.level)?;
        packet_encode::pack(
            apk,
            options.level,
            options.chunk_stored,
            optimization,
            &self.pool,
        )
    }

    /// Pack into independent O3 frames. Each frame contains a single Zstd
    /// stream of bounded records. Restore with the usual client methods.
    pub fn pack_o3(&self, apk: &[u8], options: O3Options) -> Result<(Vec<u8>, PackStats)> {
        check_level(options.level)?;
        if options.frame_bytes == Some(0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "O3 frame target must be positive",
            ));
        }
        packet_encode::o3::pack(apk, options, &self.pool)
    }

    /// Encode a file-oriented O4 archive. O3 record selection is independent
    /// of Brotli quality. Only the outer layout and compression change.
    pub fn pack_o4(&self, apk: &[u8], options: O4Options) -> Result<(Vec<u8>, PackStats)> {
        packet_encode::o4::pack(apk, options, &self.pool)
    }

    /// Inflate the columns and replay groups into disjoint APK slices.
    pub fn restore(&self, wire: &[u8], max_apk_bytes: usize) -> Result<Vec<u8>> {
        let archive = packet::Archive::parse(wire, max_apk_bytes)?;
        let mut out = decode::buffer(archive.size)?;
        archive.restore_into(&self.pool, self.stream_budget, &mut out)?;
        Ok(out)
    }

    /// Use an existing output allocation or a writable memory map. On error the
    /// buffer may be partially written and must not be published.
    pub fn restore_into(&self, wire: &[u8], destination: &mut [u8]) -> Result<()> {
        packet::Archive::parse(wire, destination.len())?.restore_into(
            &self.pool,
            self.stream_budget,
            destination,
        )
    }

    /// Restore in order from any reader to any writer with bounded I/O buffers
    /// and no scratch file. Discard any partial destination on error.
    pub fn restore_stream(
        &self,
        source: impl io::Read,
        destination: impl io::Write,
        max_apk_bytes: usize,
    ) -> Result<usize> {
        packet::restore_stream(
            &self.pool,
            source,
            destination,
            max_apk_bytes,
            self.stream_budget,
        )
    }

    /// Benchmark variant: separate wall clocks for inflation and replay. This
    /// intentionally retains all intermediate groups until the replay phase.
    pub fn restore_profiled(
        &self,
        wire: &[u8],
        max_apk_bytes: usize,
    ) -> Result<(Vec<u8>, RestoreProfile)> {
        packet::Archive::parse(wire, max_apk_bytes)?.profiled(&self.pool, self.stream_budget)
    }
}
fn check_level(level: i32) -> Result<()> {
    if zstd::compression_level_range().contains(&level) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported Zstd level",
        ))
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
    use super::{packet, Codec, MIN_BUFFER_BUDGET};

    #[test]
    fn restore_defaults_and_explicit_limits() {
        let defaults = Codec::new(0).unwrap();
        assert_eq!(defaults.threads(), 4);
        let mut budget = defaults.stream_budget;
        assert_eq!(budget.for_mode(0), 40 << 20);
        assert_eq!(budget.for_mode(packet::PREDICTED), 100 << 20);
        assert_eq!(budget.for_mode(0), 100 << 20);
        let mut next_restore = defaults.stream_budget;
        assert_eq!(next_restore.for_mode(0), 40 << 20);

        let bound = packet::MAX_PLAN + zstd::zstd_safe::compress_bound(packet::MAX_OUTPUT);
        assert_eq!(MIN_BUFFER_BUDGET, bound.next_multiple_of(1 << 20));
        let custom = Codec::with_stream_budget(2, 25 << 20).unwrap();
        assert_eq!(custom.threads(), 2);
        let mut budget = custom.stream_budget;
        assert_eq!(budget.for_mode(packet::PREDICTED), 25 << 20);
        assert_eq!(Codec::with_stream_budget(0, 25 << 20).unwrap().threads(), 4);
        for bytes in [0, 24 << 20, MIN_BUFFER_BUDGET - 1] {
            let err = Codec::with_stream_budget(4, bytes).err().unwrap();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        }
        assert_eq!(Codec::for_packing(2).unwrap().threads(), 2);
    }
}

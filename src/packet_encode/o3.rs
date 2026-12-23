//! Group adjacent selected plans, preserving the original APK order.
//! The server's trial frames are only for comparing representations. None
//! of their Zstd envelopes or histories is embedded in the final stream.
use super::{prepare, Candidate, Compare};
use crate::bytes::{invalid, Result};
use crate::packet::{self, o3, Info};
use crate::{decode, O3Options, Optimization, PackStats};
use rayon::{prelude::*, ThreadPool};

#[derive(Default, Clone, Copy)]
pub(super) struct Boundary {
    pub(super) apk: usize,
    pub(super) plan: usize,
}

pub(super) struct Plans {
    pub(super) data: Vec<u8>,
    pub(super) boundaries: Vec<Boundary>,
    raw_chunk: usize,
}

impl Plans {
    fn new(apk_bytes: usize, stats: &PackStats, target: usize) -> Result<Self> {
        let raw_chunk = target.min(packet::MAX_OUTPUT);
        // A streamed candidate already includes its 17-byte record headers.
        // Other candidates need at most one header each, plus one per extra
        // raw chunk. Missing even a few bytes could double a multi-GiB Vec.
        let capacity = stats
            .groups
            .checked_add(apk_bytes / raw_chunk)
            .and_then(|n| n.checked_mul(o3::MAX_HEADER))
            .and_then(|n| n.checked_add(stats.plan_bytes))
            .ok_or_else(|| invalid("O3 plan size overflow"))?;
        let mut data = Vec::new();
        data.try_reserve_exact(capacity)
            .map_err(|_| std::io::ErrorKind::OutOfMemory)?;
        Ok(Self {
            data,
            boundaries: vec![Boundary::default()],
            raw_chunk,
        })
    }

    fn record(&mut self, info: Info, body: &[u8]) -> Result<()> {
        let start = self.boundaries.last().unwrap().apk;
        o3::append(&mut self.data, info, body)?;
        self.boundaries.push(Boundary {
            apk: start
                .checked_add(info.output)
                .ok_or_else(|| invalid("APK size overflow"))?,
            plan: self.data.len(),
        });
        Ok(())
    }

    fn raw(&mut self, bytes: &[u8]) -> Result<()> {
        for chunk in bytes.chunks(self.raw_chunk) {
            self.record(
                Info {
                    mode: 0,
                    output: chunk.len(),
                    plan: chunk.len(),
                    compressed: 0,
                    plain: 0,
                    corrections: 0,
                },
                chunk,
            )?;
        }
        Ok(())
    }

    fn append(&mut self, apk: &[u8], packet: Candidate) -> Result<()> {
        let info = Info {
            compressed: 0,
            ..packet.info
        };
        let start = self.boundaries.last().unwrap().apk;
        let end = start
            .checked_add(info.output)
            .filter(|&n| n <= apk.len())
            .ok_or_else(|| invalid("invalid selected APK range"))?;
        match info.mode {
            0 | packet::STORED => self.raw(&apk[start..end])?,
            packet::STREAMED => {
                let body = decode::inflate(&packet.frame, info.plan)?;
                packet::streamed::visit(&body, |record, data| {
                    if record.mode == 0 {
                        self.raw(data)
                    } else {
                        self.record(record, data)
                    }
                })?;
            }
            _ => self.record(info, &decode::inflate(&packet.frame, info.plan)?)?,
        }
        if self.boundaries.last().unwrap().apk != end {
            return Err(invalid("inconsistent selected APK range"));
        }
        Ok(())
    }

    fn frames(&self, target: usize, level: i32, pool: &ThreadPool) -> Result<Vec<Candidate>> {
        let b = &self.boundaries;
        let records = b.len() - 1;
        let count = b[records].apk.div_ceil(target).min(records);
        let cuts = packet::split::partition_by(records, count, |i| b[i].apk as u64);
        pool.install(|| {
            cuts.par_windows(2)
                .map(|pair| {
                    let start = b[pair[0]];
                    let end = b[pair[1]];
                    let mut z = zstd::bulk::Compressor::new(level)?;
                    z.window_log(o3::WINDOW_LOG)?;
                    z.include_checksum(true)?;
                    z.include_contentsize(true)?;
                    Candidate::encode(
                        &mut z,
                        packet::GROUPED,
                        end.apk - start.apk,
                        &self.data[start.plan..end.plan],
                    )
                })
                .collect()
        })
    }
}

pub(super) fn select(
    apk: &[u8],
    options: O3Options,
    pool: &ThreadPool,
) -> Result<(Plans, PackStats)> {
    // Keep the bounded per-record search independent of the more expensive
    // outer compression level. Low levels are useful for fast server builds.
    let target = options.frame_bytes.unwrap_or(usize::MAX);
    let (packets, stats) = prepare(apk, options.level.min(19), true, Optimization::O3, pool)?;
    let mut plans = Plans::new(apk.len(), &stats, target)?;
    for p in packets {
        plans.append(apk, p.best)?;
    }
    if plans.boundaries.last().unwrap().apk != apk.len() || apk.is_empty() {
        return Err(invalid("incomplete O3 plan"));
    }
    Ok((plans, stats))
}

pub(crate) fn pack(
    apk: &[u8],
    options: O3Options,
    pool: &ThreadPool,
) -> Result<(Vec<u8>, PackStats)> {
    let target = options.frame_bytes.unwrap_or(usize::MAX);
    let (plans, mut stats) = select(apk, options, pool)?;
    let frames = plans.frames(target, options.level, pool)?;
    stats.groups = frames.len();
    stats.plan_bytes = plans.data.len();
    drop(plans);
    let capacity = frames
        .iter()
        .try_fold(packet::ARCHIVE_HEADER, |n, f| n.checked_add(f.wire_len()))
        .ok_or_else(|| invalid("O3 archive size overflow"))?;
    let mut wire = Vec::new();
    wire.try_reserve_exact(capacity)
        .map_err(|_| std::io::ErrorKind::OutOfMemory)?;
    packet::write_header(&mut wire, apk.len() as u64)?;
    for frame in frames {
        frame.info.write(&mut wire);
        wire.extend_from_slice(&frame.frame);
    }
    // Validate the final grouping and both prediction profiles with the
    // actual streaming reader before handing the archive to a distributor.
    let mut check = Compare(apk);
    packet::restore_stream(
        pool,
        wire.as_slice(),
        &mut check,
        apk.len(),
        packet::Budget::Auto,
    )?;
    if !check.0.is_empty() {
        return Err(invalid("short O3 replay"));
    }
    Ok((wire, stats))
}

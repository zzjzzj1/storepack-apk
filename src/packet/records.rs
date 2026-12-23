//! Bounded record replay for O2 large entries and O3 groups. The caller
//! owns the single Zstd decoder. Workers only receive independent records.
use super::{o3, run_worker, streamed, Buffer, Info, OrderedPackets, GROUPED, STREAMED};
use crate::bytes::{invalid, Result};
use crate::stored;
use rayon::ThreadPool;
use std::io::{Read, Write};
use std::sync::mpsc;

// Charge buffered input, Zstd I/O blocks and decoder state once per decoder.
pub(super) const DECODER_OVERHEAD: usize = 1 << 20;

pub(crate) struct Records<'a> {
    reader: &'a mut dyn Read,
    plan: usize,
    output: usize,
    grouped: bool,
    budget: usize,
}

impl<'a> Records<'a> {
    /// The O4 caller has already validated the outer directory and owns the decoder.
    pub(crate) fn grouped(
        reader: &'a mut dyn Read,
        plan: usize,
        output: usize,
        budget: usize,
    ) -> Self {
        Self {
            reader,
            plan,
            output,
            grouped: true,
            budget,
        }
    }

    pub(crate) fn complete(&self) -> bool {
        self.plan == 0 && self.output == 0
    }

    /// Validate the header, frame totals and single-record cost before
    /// reserving a slot or allocating the record body.
    pub fn next(&mut self) -> Result<Option<Info>> {
        if self.output == 0 {
            return Ok(None);
        }
        let info = if self.grouped {
            o3::read_header(self.reader, &mut self.plan, self.output)?
        } else {
            streamed::next_header(self.reader, &mut self.plan)?
        };
        if info.output > self.output || info.plan > self.plan {
            return Err(invalid("record exceeds streaming frame"));
        }
        if info.memory() > self.budget {
            return Err(invalid("window and record exceed streaming buffer budget"));
        }
        self.output -= info.output;
        self.plan -= info.plan;
        Ok(Some(info))
    }

    pub fn load(&mut self, info: Info) -> Result<Job> {
        let mut body = Buffer::new(info.plan)?;
        self.reader.read_exact(&mut body)?;
        Ok(Job {
            info,
            body,
            grouped: self.grouped,
        })
    }
}

pub(crate) struct Job {
    info: Info,
    body: Buffer,
    grouped: bool,
}

impl Job {
    fn replay(self) -> Result<Buffer> {
        // A grouped predictor is never valid inside a mode 71 download.
        if self.grouped {
            self.info.replay_owned::<true>(self.body)
        } else {
            self.info.replay_owned::<false>(self.body)
        }
    }

    pub(crate) fn emit(self, use_bytes: impl FnOnce(&[u8]) -> Result<()>) -> Result<()> {
        use_bytes(&self.replay()?)
    }

    pub fn write(self, dst: &mut impl Write) -> Result<()> {
        dst.write_all(&self.replay()?)
    }
}

pub(crate) fn with_records<R>(
    info: Info,
    source: &mut impl Read,
    budget: usize,
    reserve: impl FnOnce(usize) -> Result<R>,
    consume: impl FnOnce(&mut Records<'_>) -> Result<()>,
) -> Result<()> {
    let log = match info.mode {
        STREAMED => streamed::WINDOW_LOG,
        GROUPED => o3::WINDOW_LOG,
        _ => return Err(invalid("expected a record frame")),
    };
    let prepare = |window| {
        let cost = window + DECODER_OVERHEAD;
        let available = budget
            .checked_sub(cost)
            .ok_or_else(|| invalid("decoder exceeds streaming buffer budget"))?;
        Ok((reserve(cost)?, available))
    };
    stored::with_decoder(
        source,
        info.plan,
        info.compressed,
        log,
        prepare,
        |reader, &(_, budget)| {
            let mut records = Records {
                reader,
                plan: info.plan,
                output: info.output,
                grouped: info.mode == GROUPED,
                budget,
            };
            consume(&mut records)?;
            if records.plan != 0 || records.output != 0 {
                return Err(invalid("incorrect record totals"));
            }
            Ok(())
        },
    )
}

/// Serial validation of an encoder candidate, or an already scheduled frame.
/// Only the server may validate an intermediate mode 71 candidate with DUAL.
pub(super) fn restore_serial<const DUAL: bool>(
    packet: Info,
    source: &mut impl Read,
    destination: &mut impl Write,
) -> Result<()> {
    with_records(
        packet,
        source,
        streamed::RESERVATION,
        |_| Ok(()),
        |records| {
            while let Some(info) = records.next()? {
                let job = records.load(info)?;
                destination.write_all(&info.replay_owned::<DUAL>(job.body)?)?;
            }
            Ok(())
        },
    )
}

pub(super) fn restore_ordered(
    pool: &ThreadPool,
    info: Info,
    source: &mut impl Read,
    dst: &mut impl Write,
    budget: usize,
) -> Result<()> {
    with_records(
        info,
        source,
        budget,
        |_| Ok(()),
        |records| {
            // Deliver the first output without waiting for a later network read.
            let sync = pool.current_num_threads() == 1 || pool.current_thread_index().is_some();
            while let Some(info) = records.next()? {
                records.load(info)?.write(dst)?;
                if !sync {
                    break;
                }
            }
            if records.output == 0 {
                return Ok(());
            }
            let (tx, rx) = mpsc::channel();
            let tx = &tx;
            let max_jobs = pool.current_num_threads().saturating_mul(2).min(16);
            let mut queue = OrderedPackets::new(max_jobs)?;
            pool.in_place_scope_fifo(|scope| -> Result<()> {
                while let Some(info) = records.next()? {
                    let cost = info.memory();
                    while !queue.has_room(cost, records.budget, max_jobs) {
                        queue.collect(&rx, dst, true)?;
                    }
                    let sequence = queue.reserve(cost);
                    let job = records.load(info)?;
                    scope.spawn_fifo(move |_| run_worker(tx, sequence, || job.replay()));
                    queue.collect(&rx, dst, false)?;
                }
                while !queue.pending.is_empty() {
                    queue.collect(&rx, dst, true)?;
                }
                Ok(())
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn largest_o2_record_fits_the_minimum_budget_and_larger_headers_fail() {
        let work = 16 << 20;
        let budget = crate::MIN_BUFFER_BUDGET - (1 << streamed::WINDOW_LOG) - DECODER_OVERHEAD;
        assert_eq!(budget, work);
        for n in [work, work + 1] {
            // Only the fixed header is present. Admission never reads the body.
            let mut h = [0u8; 17];
            h[1..5].copy_from_slice(&(n as u32).to_le_bytes());
            h[5..9].copy_from_slice(&(n as u32).to_le_bytes());
            let mut reader = &h[..];
            let mut records = Records {
                reader: &mut reader,
                plan: n + h.len(),
                output: n,
                grouped: false,
                budget,
            };
            assert_eq!(records.next().is_ok(), n == work);
        }
    }

    #[test]
    fn failed_decoder_reservation_consumes_only_the_fixed_prefix() {
        let mut z = zstd::bulk::Compressor::new(1).unwrap();
        z.include_checksum(true).unwrap();
        let mut plan = vec![0; 17];
        plan[1] = 128;
        plan[5] = 128;
        plan.extend(0..128);
        let frame = z.compress(&plan).unwrap();
        let info = Info {
            mode: STREAMED,
            output: 128,
            plan: plan.len(),
            compressed: frame.len(),
            plain: 0,
            corrections: 0,
        };
        let mut source = &frame[..];
        let result = with_records(
            info,
            &mut source,
            crate::MIN_BUFFER_BUDGET,
            |cost| {
                assert_eq!(cost, plan.len() + DECODER_OVERHEAD);
                Err::<(), _>(io::ErrorKind::WriteZero.into())
            },
            |_| panic!("must not decode after an earlier writer failed"),
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WriteZero);
        assert_eq!(source, &frame[stored::PREFIX..]);
    }
}

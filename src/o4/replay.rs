use super::{brotli, O4Index, DECODER_BUDGET, INDEX_BUDGET, O4_BUFFER_BUDGET, SLOT_BUDGET};
use crate::bytes::{invalid, Result};
use crate::packet::{records::Records, Budget};
use std::io::Read;

impl O4Index {
    /// Space for the shared index and exactly one complete worker.
    pub fn minimum_budget(&self) -> usize {
        INDEX_BUDGET + SLOT_BUDGET
    }
    /// Always reserve an independent decoder and an entire record workspace.
    /// Record sizes cannot affect the decoder limit or another group's budget.
    pub fn decoder_slots(&self, workers: usize, bytes: usize) -> Result<usize> {
        if workers == 0 || bytes < self.minimum_budget() {
            return Err(invalid("O4 requires the index and one full decoder slot"));
        }
        let slots = (bytes - INDEX_BUDGET) / SLOT_BUDGET;
        Ok(workers.min(self.groups().len()).min(slots))
    }
    pub(crate) fn allowance(&self, workers: usize, policy: Budget) -> Result<Pool> {
        let budget = match policy {
            Budget::Auto => O4_BUFFER_BUDGET,
            Budget::Fixed(n) => n,
        };
        Ok(Pool {
            slots: self.decoder_slots(workers, budget)?,
        })
    }
}

pub(crate) struct Pool {
    pub slots: usize,
}

impl Pool {
    pub(crate) fn decode(
        &self,
        index: &O4Index,
        id: usize,
        src: &mut impl Read,
        mut write: impl FnMut(usize, &[u8]) -> Result<()>,
    ) -> Result<usize> {
        let group = index.group(id)?;
        let mut digest = crc32fast::Hasher::new();
        brotli::with_decoder(
            src,
            group.source_length,
            group.source_crc,
            DECODER_BUDGET,
            |reader| {
                let mut records = Records::grouped(
                    reader,
                    group.plan_bytes,
                    group.apk_length,
                    group.max_record_bytes,
                );
                let mut next = group.output_start;
                for i in group.first..group.first + group.record_count {
                    let rec = records
                        .next()?
                        .ok_or_else(|| invalid("missing O4 record"))?;
                    let offset = if index.reordered() {
                        let (pos, len) = index.record(i)?;
                        if rec.output != len {
                            return Err(invalid("O4 record length disagrees with index"));
                        }
                        pos
                    } else {
                        let pos = next;
                        next += rec.output;
                        pos
                    };
                    records.load(rec)?.emit(|data| {
                        if data.len() != rec.output {
                            return Err(invalid("wrong O4 record output"));
                        }
                        digest.update(data);
                        write(offset, data)
                    })?;
                }
                if !records.complete() {
                    return Err(invalid("wrong O4 group totals"));
                }
                Ok(())
            },
        )?;
        if digest.finalize() != group.output_crc {
            return Err(invalid("O4 group APK checksum mismatch"));
        }
        Ok(group.apk_length)
    }
}

pub(crate) fn eof(src: &mut impl Read) -> Result<()> {
    loop {
        match src.read(&mut [0]) {
            Ok(0) => return Ok(()),
            Ok(_) => return Err(invalid("trailing O4 input")),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

//! Reuse O3's byte-exact records. Only whole records move. Compare the
//! complete on-wire sizes; the decoder never needs to reproduce this search.
mod order;
use super::o3::{self, Plans};
use crate::bytes::{invalid, Result};
use crate::o4::{self, O4Index, O4Layout, O4Options};
use crate::{packet, O3Options, PackStats};
use rayon::{prelude::*, ThreadPool};
use std::{io, ops::Range};

struct Record {
    plan: Range<usize>,
    apk: Range<usize>,
    cost: usize,
}

fn collect(plans: &Plans) -> Result<Vec<Record>> {
    if plans.boundaries.len() - 1 > o4::MAX_RECORDS {
        return Err(invalid("too many records for the bounded O4 directory"));
    }
    plans
        .boundaries
        .windows(2)
        .map(|bounds| {
            let plan = bounds[0].plan..bounds[1].plan;
            let apk = bounds[0].apk..bounds[1].apk;
            let mut bytes = &plans.data[plan.clone()];
            let mut remaining = bytes.len();
            let info = packet::o3::read_header(&mut bytes, &mut remaining, apk.len())?;
            if info.output != apk.len()
                || info.plan != remaining
                || info.memory() > crate::MIN_BUFFER_BUDGET
            {
                return Err(invalid("invalid inner O4 record"));
            }
            Ok(Record {
                plan,
                apk,
                cost: info.memory(),
            })
        })
        .collect()
}

// The target is in transformed bytes. The 4-worker default should also
// have enough groups on medium-size APKs. Never split an inner record.
fn ranges(records: &[Record], order: &[usize], target: usize) -> Result<Vec<Range<usize>>> {
    let mut prefix = vec![0usize];
    for &i in order {
        prefix.push(prefix.last().unwrap() + records[i].plan.len())
    }
    let bytes = *prefix.last().unwrap();
    let lower = if bytes >= 128 << 20 { 4 } else { 1 };
    let n = ((bytes / target) + usize::from(bytes % target >= target.div_ceil(2)))
        .max(lower)
        .min(order.len());
    if n > o4::MAX_GROUPS {
        return Err(invalid("too many O4 groups, increase the group target"));
    }
    let mut groups = Vec::with_capacity(n);
    let mut start = 0;
    for i in 1..n {
        let ideal = (bytes as u128 * i as u128).div_ceil(n as u128) as usize;
        let k = prefix.partition_point(|&p| p < ideal);
        let before = k.saturating_sub(1);
        let delta = |j: usize| (prefix[j] as u128 * n as u128).abs_diff(bytes as u128 * i as u128);
        let end = if delta(before) <= delta(k) { before } else { k };
        let end = end.clamp(start + 1, order.len() - (n - i));
        groups.push(start..end);
        start = end;
    }
    groups.push(start..order.len());
    Ok(groups)
}

struct Payload {
    frame: Vec<u8>,
    fields: [u32; 6],
}
struct Archive {
    header: Vec<u8>,
    groups: Vec<Payload>,
    size: usize,
}

struct Encoder<'a> {
    apk: &'a [u8],
    records: &'a [Record],
    data: &'a [u8],
    options: O4Options,
}
impl Encoder<'_> {
    fn group(&self, order: &[usize]) -> Result<Payload> {
        let size: usize = order.iter().map(|&i| self.records[i].plan.len()).sum();
        if size > o4::MAX_GROUP_BYTES {
            return Err(invalid("O4 group exceeds transformed byte limit"));
        }
        let mut plan = Vec::new();
        plan.try_reserve_exact(size)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        let mut crc = crc32fast::Hasher::new();
        let mut cost = 0;
        for &i in order {
            let r = &self.records[i];
            cost = cost.max(r.cost);
            plan.extend_from_slice(&self.data[r.plan.clone()]);
            crc.update(&self.apk[r.apk.clone()]);
        }
        let frame = o4::compress(&plan, self.options.quality)?;
        if frame.len() > o4::MAX_GROUP_BYTES {
            return Err(invalid("oversized Brotli payload"));
        }
        let fields = [
            order.len() as u32,
            size as u32,
            frame.len() as u32,
            cost as u32,
            crc32fast::hash(&frame),
            crc.finalize(),
        ];
        Ok(Payload { frame, fields })
    }
    fn candidate(&self, order: &[usize], pool: &ThreadPool) -> Result<Archive> {
        let contiguous = order.iter().copied().eq(0..self.records.len());
        let cuts = ranges(self.records, order, self.options.group_bytes)?;
        let groups: Vec<Payload> = pool.install(|| {
            cuts.par_iter()
                .map(|cut| self.group(&order[cut.clone()]))
                .collect::<Result<_>>()
        })?;
        let offsets: Vec<usize> = if contiguous {
            cuts.iter()
                .map(|g| self.records[g.end - 1].apk.end)
                .collect()
        } else {
            order.iter().map(|&i| self.records[i].apk.start).collect()
        };
        let fields: Vec<_> = groups.iter().map(|g| g.fields).collect();
        let header = o4::encode_index(self.apk.len(), &offsets, order.len(), contiguous, &fields)?;
        let size = groups
            .iter()
            .try_fold(header.len(), |n, g| n.checked_add(g.frame.len()))
            .ok_or_else(|| invalid("O4 archive size overflow"))?;
        Ok(Archive {
            header,
            groups,
            size,
        })
    }
}

// Decode through the same bounded client as production, comparing each
// extent with the corresponding APK bytes (including signing data).
fn verify(apk: &[u8], wire: &[u8]) -> Result<()> {
    let mut data = wire;
    let index = O4Index::read(&mut data, apk.len())?;
    if index.apk_bytes() != apk.len() || index.archive_bytes() != wire.len() as u64 {
        return Err(invalid("incorrect O4 archive extent"));
    }
    let replay = index.allowance(1, packet::Budget::Auto)?;
    for id in 0..index.groups().len() {
        replay.decode(&index, id, &mut data, |pos, bytes| {
            if apk.get(pos..pos + bytes.len()) != Some(bytes) {
                return Err(invalid("O4 replay differs from APK"));
            }
            Ok(())
        })?;
    }
    o4::eof(&mut data)
}

pub(crate) fn pack(
    apk: &[u8],
    options: O4Options,
    pool: &ThreadPool,
) -> Result<(Vec<u8>, PackStats)> {
    if options.quality > 11 || !(1..=128 << 20).contains(&options.group_bytes) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "O4 quality must be 0..11 and group target 1 byte..128 MiB",
        ));
    }
    let (plans, mut stats) = o3::select(apk, O3Options::default(), pool)?;
    let records = collect(&plans)?;
    let enc = Encoder {
        apk,
        records: &records,
        data: &plans.data,
        options,
    };
    let original: Vec<_> = (0..records.len()).collect();
    let mut best = if options.layout != O4Layout::Reordered {
        Some(enc.candidate(&original, pool)?)
    } else {
        None
    };
    if options.layout != O4Layout::Original {
        for order in order::candidates(&records, &plans.data)? {
            if order == original && best.is_some() {
                continue;
            }
            let candidate = enc.candidate(&order, pool)?;
            if best.as_ref().is_none_or(|a| candidate.size < a.size) {
                best = Some(candidate)
            }
        }
    }
    let best = match best {
        Some(b) => b,
        None => enc.candidate(&original, pool)?,
    };
    stats.groups = best.groups.len();
    stats.plan_bytes = plans.data.len();
    drop(plans);
    let mut wire = best.header;
    wire.try_reserve_exact(best.size - wire.len())
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    for g in best.groups {
        wire.extend_from_slice(&g.frame)
    }
    verify(apk, &wire)?;
    Ok((wire, stats))
}

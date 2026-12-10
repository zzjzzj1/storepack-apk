use crate::bytes::{invalid, Cursor, Result};
use crate::deflate::{self, Readers};
use crate::tokens::{Distances, Filters, Literals, Sequences};

pub(crate) const MAGIC: &[u8; 8] = b"APKRPL03";
pub(crate) const FIELDS: usize = 7;
pub(crate) const TABLE_BYTES: usize = (FIELDS - 1) * 4;
pub(crate) const MAX_OUTPUT_GROUP: usize = 32 << 20;
pub(crate) const MAX_PLAN: usize = 64 << 20;

pub(crate) fn replay(plan: &[u8], output: &mut [u8]) -> Result<()> {
    replay_plan(plan, output, None)
}
pub(crate) fn replay_plan(plan: &[u8], output: &mut [u8], filters: Option<Filters>) -> Result<()> {
    let mut r = Cursor(plan);
    let mut sizes = [0; FIELDS - 1];
    for n in &mut sizes {
        *n = r.u32()? as usize;
    }
    let mut fields: [&[u8]; FIELDS] = Default::default();
    for (slot, size) in fields.iter_mut().zip(sizes) {
        *slot = r.take(size)?;
    }
    fields[FIELDS - 1] = r.0;
    replay_inner(fields, output, filters)
}

pub(crate) fn replay_fields(fields: [&[u8]; FIELDS], output: &mut [u8]) -> Result<()> {
    replay_inner(fields, output, None)
}
fn replay_inner(
    fields: [&[u8]; FIELDS],
    mut output: &mut [u8],
    filters: Option<Filters>,
) -> Result<()> {
    let [records, raw, headers, runs, lengths, distances, literals] = fields;
    let mut records = Cursor(records);
    let mut raw = Cursor(raw);
    let f = filters.unwrap_or_default();
    let packet = filters.is_some();
    let mut c = Readers {
        headers: Cursor(headers),
        sequences: Sequences::new(runs, lengths, f.sequences)?,
        distances: Distances::new(distances, f.distances)?,
        literals: Literals::new(literals, f.literal_bits)?,
    };
    while !records.0.is_empty() {
        let record = records.var()?;
        let shift = if packet { 2 } else { 1 };
        let n = (record >> shift) as usize;
        let kind = record & ((1 << shift) - 1);
        if n == 0 {
            return Err(invalid("zero-length record"));
        }
        let (dst, tail) = output
            .split_at_mut_checked(n)
            .ok_or_else(|| invalid("record exceeds output"))?;
        if kind == 0 {
            dst.copy_from_slice(raw.take(n)?);
        } else {
            let (blocks, prefix) = if kind >= 2 {
                (Some(records.var()?), records.byte()?)
            } else {
                (None, 1)
            };
            let phase = if kind == 3 && f.literal_bits != 0 {
                records.byte()?
            } else {
                0
            };
            if phase > 7 {
                return Err(invalid("invalid literal phase"));
            }
            deflate::replay(&mut c, dst, packet, blocks, prefix, kind == 3, phase)?;
        }
        output = tail;
    }
    if !output.is_empty()
        || !raw.0.is_empty()
        || !c.headers.0.is_empty()
        || !c.sequences.empty()
        || !c.distances.empty()
        || !c.literals.empty()
    {
        return Err(invalid("unconsumed columns or incomplete output"));
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) struct GroupInfo {
    pub output: usize,
    pub plan: usize,
    pub compressed: usize,
}
impl GroupInfo {
    pub fn inflate(self, frame: &[u8]) -> Result<Vec<u8>> {
        let plan = zstd::bulk::decompress(frame, self.plan)?;
        if plan.len() != self.plan {
            return Err(invalid("incorrect decoded group size"));
        }
        Ok(plan)
    }
    pub fn memory(self) -> usize {
        self.output + self.plan + self.compressed
    }
}
pub(crate) fn batch_len(groups: &[GroupInfo], workers: usize) -> usize {
    let mut bytes = 0usize;
    let mut count = 0;
    for g in groups.iter().take(workers.saturating_mul(2)) {
        if count > 0 && bytes + g.memory() > 192 << 20 {
            break;
        }
        bytes += g.memory();
        count += 1;
    }
    count
}
pub(crate) struct Directory {
    pub global: bool,
    pub size: usize,
    pub groups: Vec<GroupInfo>,
    pub plan_bytes: usize,
}
impl Directory {
    pub fn read(source: &mut impl std::io::Read, limit: usize) -> Result<Self> {
        let mut prefix = [0; 16];
        source.read_exact(&mut prefix)?;
        let mut r = Cursor(&prefix);
        let magic = r.take(8)?;
        let global = match magic {
            b"APKRPL01" => false,
            b"APKRPL02" => true,
            magic if magic == MAGIC => true,
            _ => return Err(invalid("invalid APK replay format or version")),
        };
        let size = usize::try_from(u64::from_le_bytes(r.take(8)?.try_into().unwrap()))
            .map_err(|_| invalid("APK size is not addressable"))?;
        if size > limit {
            return Err(invalid("APK exceeds caller's output limit"));
        }
        if magic != MAGIC {
            // Both older headers have a 32-byte APK digest before the count.
            source.read_exact(&mut [0; 32])?;
        }
        let mut count_bytes = [0; 4];
        source.read_exact(&mut count_bytes)?;
        let count = u32::from_le_bytes(count_bytes) as usize;
        if count > size {
            return Err(invalid("invalid frame count"));
        }
        let mut groups = Vec::with_capacity(count.min(4096));
        let mut total = 0usize;
        let mut plan_bytes = 0usize;
        for _ in 0..count {
            let mut row = [0; 12];
            let bytes = if global { &mut row[..8] } else { &mut row[..] };
            source.read_exact(bytes)?;
            let mut rec = Cursor(bytes);
            let output = rec.u32()? as usize;
            let plan = rec.u32()? as usize;
            let compressed = if global { 0 } else { rec.u32()? as usize };
            if output == 0
                || output > MAX_OUTPUT_GROUP
                || !(TABLE_BYTES..=MAX_PLAN).contains(&plan)
                || (!global
                    && (compressed == 0 || compressed > zstd::zstd_safe::compress_bound(plan)))
            {
                return Err(invalid("invalid group sizes"));
            }
            total = total
                .checked_add(output)
                .ok_or_else(|| invalid("APK size overflow"))?;
            if global {
                plan_bytes = plan_bytes
                    .checked_add(plan)
                    .ok_or_else(|| invalid("column data size overflow"))?;
            }
            if total > size {
                return Err(invalid("groups exceed APK size"));
            }
            groups.push(GroupInfo {
                output,
                plan,
                compressed,
            });
        }
        if total != size {
            return Err(invalid("incorrect total group size"));
        }
        Ok(Self {
            global,
            size,
            groups,
            plan_bytes,
        })
    }
    pub fn split<'a>(&self, mut output: &'a mut [u8]) -> Vec<&'a mut [u8]> {
        debug_assert_eq!(output.len(), self.size);
        let mut chunks = Vec::with_capacity(self.groups.len());
        for g in &self.groups {
            let (chunk, rest) = output.split_at_mut(g.output);
            chunks.push(chunk);
            output = rest;
        }
        chunks
    }
}
pub(crate) struct Frame<'a> {
    pub info: GroupInfo,
    pub bytes: &'a [u8],
}
impl Frame<'_> {
    pub fn inflate(&self) -> Result<Vec<u8>> {
        self.info.inflate(self.bytes)
    }
}
pub(crate) enum Payload<'a> {
    Global(&'a [u8]),
    Independent(Vec<Frame<'a>>),
}
pub(crate) struct Archive<'a> {
    pub directory: Directory,
    pub payload: Payload<'a>,
}
impl<'a> Archive<'a> {
    pub fn parse(mut data: &'a [u8], limit: usize) -> Result<Self> {
        let directory = Directory::read(&mut data, limit)?;
        if directory.global {
            crate::global::validate_frame_header(data, directory.plan_bytes)?;
            if zstd::zstd_safe::find_frame_compressed_size(data).ok() != Some(data.len()) {
                return Err(invalid("expected exactly one complete Zstd frame"));
            }
            return Ok(Self {
                directory,
                payload: Payload::Global(data),
            });
        }
        let mut r = Cursor(data);
        let frames = directory
            .groups
            .iter()
            .map(|&info| {
                Ok(Frame {
                    info,
                    bytes: r.take(info.compressed)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if !r.0.is_empty() {
            return Err(invalid("unexpected trailing data"));
        }
        Ok(Self {
            directory,
            payload: Payload::Independent(frames),
        })
    }
}

use super::{INDEX_BUDGET, MAX_GROUPS, MAX_GROUP_BYTES, MAX_RECORDS, MODE};
use crate::bytes::{invalid, Cursor, Result};
use crate::{packet, MIN_BUFFER_BUDGET};
use std::{
    io::{self, Read},
    mem::size_of,
};

// Table: group count, record count (top bit = contiguous), then either a u64
// end per group or a u64 start per record, followed by six u32s per group.
// The compressed table includes its Zstd content size and frame checksum.
const CONTIGUOUS: u32 = 1 << 31;
const TABLE_MAX: usize = 384 << 10;
const ENCODED_MAX: usize = 400 << 10;
const PREFIX: usize = packet::ARCHIVE_HEADER + 5;
const FIELDS: usize = 6;

pub(super) fn allocated<T>(count: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(count)
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    Ok(v)
}

/// One independently downloadable payload. A reordered group may write
/// several non-adjacent APK ranges, so it does not expose a single apkOffset.
#[derive(Debug)]
pub struct O4Group {
    pub source_offset: u64,
    pub source_length: usize,
    pub apk_length: usize,
    pub record_count: usize,
    pub plan_bytes: usize,
    pub max_record_bytes: usize,
    pub(crate) first: usize,
    pub(crate) output_start: usize,
    pub(crate) source_crc: u32,
    pub(crate) output_crc: u32,
}

/// Validated immutable map from O4 group streams to disjoint APK ranges.
/// Read it once before making any concurrent writes.
#[derive(Debug)]
pub struct O4Index {
    size: usize,
    prefix: usize,
    bytes: u64,
    groups: Vec<O4Group>,
    positions: Vec<usize>,
    sorted: Vec<usize>,
}

pub(crate) fn encode_index(
    size: usize,
    positions: &[usize],
    records: usize,
    contiguous: bool,
    fields: &[[u32; FIELDS]],
) -> Result<Vec<u8>> {
    if !(1..=MAX_RECORDS).contains(&records)
        || !(1..=MAX_GROUPS).contains(&fields.len())
        || positions.len() != if contiguous { fields.len() } else { records }
    {
        return Err(invalid("invalid O4 directory dimensions"));
    }
    let mut table = allocated(8 + positions.len() * 8 + fields.len() * FIELDS * 4)?;
    table.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    let count = records as u32 | if contiguous { CONTIGUOUS } else { 0 };
    table.extend_from_slice(&count.to_le_bytes());
    for &at in positions {
        table.extend_from_slice(&(at as u64).to_le_bytes())
    }
    for group in fields {
        for v in group {
            table.extend_from_slice(&v.to_le_bytes());
        }
    }
    let mut compressor = zstd::bulk::Compressor::new(12)?;
    compressor.include_checksum(true)?;
    compressor.include_contentsize(true)?;
    compressor.window_log(19)?;
    let compressed = compressor.compress(&table)?;
    if table.len() > TABLE_MAX || compressed.len() > ENCODED_MAX {
        return Err(invalid("oversized O4 directory"));
    }
    let mut out = allocated(PREFIX + compressed.len())?;
    packet::write_header(&mut out, size as u64)?;
    out.push(MODE);
    out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
    out.extend_from_slice(&compressed);
    Ok(out)
}

impl O4Index {
    /// Identify O4 from the first 17 bytes. Use read() to validate the directory.
    pub fn matches(prefix: &[u8]) -> bool {
        prefix.starts_with(packet::MAGIC) && prefix.get(packet::ARCHIVE_HEADER) == Some(&MODE)
    }
    /// Read exactly the directory, leaving the reader at the first group.
    /// Callers reading a standalone directory should also check for EOF.
    pub fn read(src: &mut impl Read, limit: usize) -> Result<Self> {
        let size = packet::read_header(src, limit)?;
        let mut tag = [0u8; 5];
        src.read_exact(&mut tag)?;
        if tag[0] != MODE || size == 0 {
            return Err(invalid("expected a nonempty O4 archive"));
        }
        let len = u32::from_le_bytes(tag[1..].try_into().unwrap()) as usize;
        if !(6..=ENCODED_MAX).contains(&len) {
            return Err(invalid("O4 directory length"));
        }
        let mut data = crate::decode::buffer(len)?;
        src.read_exact(&mut data)?;
        let table = inflate_table(&data)?;
        drop(data);
        Self::parse(&table, size, PREFIX + len)
    }
    fn parse(table: &[u8], size: usize, prefix: usize) -> Result<Self> {
        let mut d = Cursor(table);
        let n = d.u32()? as usize;
        let flags = d.u32()?;
        let sequential = flags & CONTIGUOUS != 0;
        let total = (flags & !CONTIGUOUS) as usize;
        if n == 0 || n > MAX_GROUPS || total < n || total > MAX_RECORDS || total > size {
            return Err(invalid("invalid O4 group or record count"));
        }
        let offsets = if sequential { n } else { total };
        let work = table.len() + size_of::<O4Group>() * n + size_of::<usize>() * (2 * offsets + 1);
        if work > INDEX_BUDGET || d.0.len() != 8 * offsets + 4 * FIELDS * n {
            return Err(invalid("invalid O4 directory dimensions"));
        }
        let mut positions = allocated(offsets)?;
        for _ in 0..offsets {
            let offset = usize::try_from(u64::from_le_bytes(d.take(8)?.try_into().unwrap()))
                .map_err(|_| invalid("O4 offset out of range"))?;
            positions.push(offset)
        }
        let mut sorted = Vec::new();
        if sequential {
            if positions[0] == 0
                || positions[n - 1] != size
                || positions.windows(2).any(|p| p[0] >= p[1])
            {
                return Err(invalid("invalid O4 sequential end"));
            }
        } else {
            sorted = allocated(total + 1)?;
            sorted.extend_from_slice(&positions);
            sorted.sort_unstable();
            sorted.push(size);
            if sorted[0] != 0 || sorted.windows(2).any(|v| v[0] >= v[1]) {
                return Err(invalid("O4 offsets overlap or leave a gap"));
            }
        }
        let mut groups = allocated(n)?;
        let mut source = prefix as u64;
        let mut at = 0usize;
        let mut start = 0usize;
        for i in 0..n {
            let count = d.u32()? as usize;
            let plan = d.u32()? as usize;
            let packed = d.u32()? as usize;
            let cost = d.u32()? as usize;
            let source_crc = d.u32()?;
            let output_crc = d.u32()?;
            if count == 0
                || count > total - at
                || plan < 10 * count
                || plan > MAX_GROUP_BYTES
                || packed == 0
                || packed > MAX_GROUP_BYTES
                || cost == 0
                || cost > MIN_BUFFER_BUDGET
            {
                return Err(invalid("invalid O4 payload descriptor"));
            }
            let len = if sequential {
                positions[i] - start
            } else {
                let mut sum = 0usize;
                for &offset in &positions[at..at + count] {
                    let bytes = extent(&sorted, offset)?;
                    if bytes > packet::MAX_PLAIN {
                        return Err(invalid("oversized O4 record"));
                    }
                    sum = sum
                        .checked_add(bytes)
                        .ok_or_else(|| invalid("O4 group output overflow"))?;
                }
                sum
            };
            if len < count || len > size - start || len > count.saturating_mul(packet::MAX_PLAIN) {
                return Err(invalid("invalid O4 group output"));
            }
            groups.push(O4Group {
                source_offset: source,
                source_length: packed,
                apk_length: len,
                record_count: count,
                plan_bytes: plan,
                max_record_bytes: cost,
                first: at,
                output_start: start,
                source_crc,
                output_crc,
            });
            source += packed as u64;
            at += count;
            start += len;
        }
        if at != total || start != size || !d.0.is_empty() {
            return Err(invalid("incomplete O4 coverage"));
        }
        if sequential {
            positions = Vec::new();
        }
        Ok(Self {
            size,
            prefix,
            bytes: source,
            groups,
            positions,
            sorted,
        })
    }

    /// Complete APK length in bytes.
    pub fn apk_bytes(&self) -> usize {
        self.size
    }
    /// Header and compressed directory, excluding the first Brotli payload.
    pub fn index_bytes(&self) -> usize {
        self.prefix
    }
    pub fn archive_bytes(&self) -> u64 {
        self.bytes
    }
    pub fn groups(&self) -> &[O4Group] {
        &self.groups
    }
    pub fn reordered(&self) -> bool {
        !self.positions.is_empty()
    }
    pub(crate) fn group(&self, id: usize) -> Result<&O4Group> {
        self.groups
            .get(id)
            .ok_or_else(|| invalid("unknown O4 group"))
    }
    pub(crate) fn span(&self, first: usize, count: usize) -> Result<&[O4Group]> {
        let end = first
            .checked_add(count)
            .ok_or_else(|| invalid("O4 group index overflow"))?;
        self.groups
            .get(first..end)
            .filter(|g| !g.is_empty())
            .ok_or_else(|| invalid("invalid O4 group range"))
    }
    pub(crate) fn record(&self, i: usize) -> Result<(usize, usize)> {
        let &at = self
            .positions
            .get(i)
            .ok_or_else(|| invalid("O4 record index"))?;
        Ok((at, extent(&self.sorted, at)?))
    }
}

fn extent(sorted: &[usize], offset: usize) -> Result<usize> {
    let i = sorted
        .binary_search(&offset)
        .map_err(|_| invalid("unknown O4 output offset"))?;
    Ok(sorted[i + 1] - offset)
}

fn inflate_table(bytes: &[u8]) -> Result<Vec<u8>> {
    use zstd::zstd_safe::{find_frame_compressed_size, get_frame_content_size};
    let n = get_frame_content_size(bytes)
        .ok()
        .flatten()
        .filter(|n| (8..=TABLE_MAX as u64).contains(n))
        .ok_or_else(|| invalid("missing or oversized O4 index"))? as usize;
    if !bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
        || bytes[4] & 4 == 0
        || find_frame_compressed_size(bytes).ok() != Some(bytes.len())
    {
        return Err(invalid("expected a single checksummed O4 index"));
    }
    let mut decoder = zstd::bulk::Decompressor::new()?;
    decoder.window_log_max(19)?;
    let mut out = crate::decode::buffer(n)?;
    if decoder.decompress_to_buffer(bytes, &mut out[..])? != n {
        return Err(invalid("wrong O4 directory size"));
    }
    Ok(out)
}

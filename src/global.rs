//! The global frame stores one size table per group followed by seven APK-wide columns.
//! A complete original DEFLATE stream stays in one replay group.
use crate::bytes::{invalid, Cursor, Result};
use crate::format::{batch_len, replay_fields, Directory, FIELDS, TABLE_BYTES};
use rayon::{prelude::*, ThreadPool};
use std::{
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    ops::Range,
};

pub(crate) fn validate_frame_header(prefix: &[u8], plan_bytes: usize) -> Result<()> {
    if !prefix.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
        || !prefix.get(4).is_some_and(|flags| flags & 4 != 0)
        || zstd::zstd_safe::get_frame_content_size(prefix).ok() != Some(Some(plan_bytes as u64))
    {
        return Err(invalid("invalid global Zstd frame header or content size"));
    }
    Ok(())
}

pub(crate) fn inflate(frame: &[u8], plan_bytes: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    body.try_reserve_exact(plan_bytes)
        .map_err(io::Error::other)?;
    let size = zstd::bulk::Decompressor::new()?.decompress_to_buffer(frame, &mut body)?;
    if size != plan_bytes {
        return Err(invalid("incorrect decoded column size"));
    }
    Ok(body)
}

struct Index {
    /// Byte ranges relative to the end of the size tables.
    groups: Vec<[Range<usize>; FIELDS]>,
    literal_start: usize,
}
impl Index {
    fn read(source: &mut impl Read, directory: &Directory) -> Result<Self> {
        let mut groups = Vec::with_capacity(directory.groups.len());
        let mut totals = [0usize; FIELDS];
        for group in &directory.groups {
            let mut table = [0; TABLE_BYTES];
            source.read_exact(&mut table)?;
            let mut r = Cursor(&table);
            let mut remaining = group.plan - TABLE_BYTES;
            let mut lengths = [0; FIELDS];
            for n in &mut lengths[..FIELDS - 1] {
                *n = r.u32()? as usize;
                remaining = remaining
                    .checked_sub(*n)
                    .ok_or_else(|| invalid("column exceeds its group"))?;
            }
            lengths[FIELDS - 1] = remaining;
            groups.push(std::array::from_fn(|i| {
                let start = totals[i];
                // The directory bounds the sum of all group and field lengths.
                totals[i] += lengths[i];
                start..totals[i]
            }));
        }
        let mut next = 0;
        let bases = totals.map(|n| {
            let start = next;
            next += n;
            start
        });
        for row in &mut groups {
            for (range, base) in row.iter_mut().zip(bases) {
                range.start += base;
                range.end += base;
            }
        }
        Ok(Self {
            groups,
            literal_start: bases[FIELDS - 1],
        })
    }
}

pub(crate) fn replay(
    pool: &ThreadPool,
    directory: &Directory,
    mut body: &[u8],
    apk: &mut [u8],
) -> Result<()> {
    let index = Index::read(&mut body, directory)?;
    let chunks = directory.split(apk);
    pool.install(|| {
        index
            .groups
            .par_iter()
            .zip(chunks)
            .try_for_each(|(row, dst)| {
                let fields = std::array::from_fn(|i| &body[row[i].clone()]);
                replay_fields(fields, dst)
            })
    })
}

/// Keep the first six columns seekable. The final literal column can be consumed in
/// group order, so a streaming caller can start receiving output before the frame ends.
pub(crate) fn restore_stream(
    pool: &ThreadPool,
    directory: &Directory,
    mut source: impl Read,
    destination: &mut impl Write,
) -> Result<()> {
    // A Zstd frame header is at most 18 bytes. Also handle readers that return
    // only one byte per read, including when the entire frame is shorter than 18.
    let mut prefix = Vec::with_capacity(18);
    source.by_ref().take(18).read_to_end(&mut prefix)?;
    validate_frame_header(&prefix, directory.plan_bytes)?;
    let input = prefix.as_slice().chain(source);
    let mut decoder = zstd::stream::read::Decoder::new(input)?.single_frame();
    let index = Index::read(&mut decoder, directory)?;
    const IN_MEMORY_PREFIX: usize = 8 << 20;
    let mut staged = tempfile::spooled_tempfile(IN_MEMORY_PREFIX);
    if index.literal_start > IN_MEMORY_PREFIX {
        staged.roll()?;
    }
    {
        let mut buffer = BufWriter::with_capacity(1 << 20, &mut staged);
        let n = io::copy(
            &mut decoder.by_ref().take(index.literal_start as u64),
            &mut buffer,
        )?;
        if n != index.literal_start as u64 {
            return Err(invalid("truncated global columns"));
        }
        buffer.flush()?;
    }
    let mut start = 0;
    while start < directory.groups.len() {
        let end = start + batch_len(&directory.groups[start..], pool.current_num_threads());
        let rows = &index.groups[start..end];
        let mut columns: [Vec<u8>; FIELDS] = Default::default();
        for (i, column) in columns.iter_mut().enumerate() {
            let offset = rows[0][i].start;
            let size = rows[rows.len() - 1][i].end - offset;
            if size == 0 {
                continue;
            }
            column.resize(size, 0);
            if i == FIELDS - 1 {
                decoder.read_exact(column)?;
            } else {
                staged.seek(SeekFrom::Start(offset as u64))?;
                staged.read_exact(column)?;
            }
        }
        let outputs = pool.install(|| {
            rows.par_iter()
                .zip(&directory.groups[start..end])
                .map(|(row, group)| {
                    let fields = std::array::from_fn(|i| {
                        let offset = rows[0][i].start;
                        &columns[i][row[i].start - offset..row[i].end - offset]
                    });
                    let mut out = vec![0; group.output];
                    replay_fields(fields, &mut out)?;
                    Ok(out)
                })
                .collect::<Result<Vec<_>>>()
        })?;
        for out in outputs {
            destination.write_all(&out)?;
        }
        start = end;
    }
    // Consume the checksum and reject both excess decompressed bytes and a second frame.
    crate::require_eof(&mut decoder)?;
    crate::require_eof(&mut decoder.finish())
}

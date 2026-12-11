//! Large ZIP STORED payloads are ordinary checksummed Zstd frames. Decode into
//! small I/O blocks, including when a single frame covers a multi-GiB entry.
use crate::bytes::{invalid, Result};
use crate::global;
use std::io::{BufReader, Read, Write};

const BLOCK: usize = 128 << 10;
pub(crate) const IO_BYTES: usize = 2 * BLOCK;
pub(crate) const PREFIX: usize = 18;
const MAX_WINDOW_LOG: u32 = 27; // The largest default window of Zstd levels 1–22.

pub(crate) fn window_size(prefix: &[u8], output: usize) -> Result<usize> {
    global::validate_frame_header(prefix, output)?;
    let flags = prefix[4];
    if flags & 3 != 0 {
        return Err(invalid("unexpected Zstd dictionary"));
    }
    let size = if flags & 32 != 0 {
        output as u64
    } else {
        let w = *prefix
            .get(5)
            .ok_or_else(|| invalid("missing Zstd window"))?;
        let base = 1u64 << (10 + (w >> 3));
        base + (base / 8) * u64::from(w & 7)
    };
    if size > 1 << MAX_WINDOW_LOG {
        return Err(invalid("STORED frame exceeds the maximum Zstd window"));
    }
    Ok(size as usize)
}

pub(crate) fn decode(
    source: &mut impl Read,
    destination: &mut impl Write,
    output: usize,
    compressed: usize,
) -> Result<()> {
    let mut prefix = [0; PREFIX];
    let prefix = &mut prefix[..compressed.min(PREFIX)];
    source.read_exact(prefix)?;
    window_size(prefix, output)?;
    let tail = source.take((compressed - prefix.len()) as u64);
    let input = BufReader::with_capacity(BLOCK, (&*prefix).chain(tail));
    let mut decoder = zstd::stream::read::Decoder::with_buffer(input)?.single_frame();
    decoder.window_log_max(MAX_WINDOW_LOG)?;
    let mut block = vec![0; BLOCK];
    let mut left = output;
    while left != 0 {
        let n = left.min(block.len());
        decoder.read_exact(&mut block[..n])?;
        destination.write_all(&block[..n])?;
        left -= n;
    }
    crate::require_eof(&mut decoder)?;
    let input = decoder.finish();
    let (prefix, tail) = input.get_ref().get_ref();
    if !input.buffer().is_empty() || !prefix.is_empty() || tail.limit() != 0 {
        return Err(invalid("STORED packet must contain exactly one frame"));
    }
    Ok(())
}

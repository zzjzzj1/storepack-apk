//! Large ZIP STORED payloads are ordinary checksummed Zstd frames. Decode into
//! small I/O blocks, including when a single frame covers a multi-GiB entry.
use crate::bytes::{invalid, Result};
use crate::decode;
use std::io::{self, Read, Write};
use zstd::stream::{raw::Operation, zio};
use zstd::zstd_safe::{DCtx, DParameter, InBuffer, OutBuffer, WriteBuf};

const BLOCK: usize = 128 << 10;
pub(crate) const IO_BYTES: usize = 2 * BLOCK;
pub(crate) const PREFIX: usize = 18;
const MAX_WINDOW_LOG: u32 = 27; // The largest default window of Zstd levels 1–22.

pub(crate) fn window_size(prefix: &[u8], output: usize) -> Result<usize> {
    decode::validate_frame_header(prefix, output)?;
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

// Use the same single-frame reader as zstd::stream::read::Decoder, with a
// fallible context and allocation-free reporting of Zstd workspace failures.
struct SingleFrame(DCtx<'static>);
impl Operation for SingleFrame {
    fn run<C: WriteBuf + ?Sized>(
        &mut self,
        input: &mut InBuffer<'_>,
        output: &mut OutBuffer<'_, C>,
    ) -> Result<usize> {
        self.0
            .decompress_stream(output, input)
            .map_err(decode::zstd_error)
    }

    fn finish<C: WriteBuf + ?Sized>(
        &mut self,
        _output: &mut OutBuffer<'_, C>,
        finished_frame: bool,
    ) -> Result<usize> {
        if finished_frame {
            Ok(0)
        } else {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }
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
    let input = decode::Buffered::new((&*prefix).chain(tail), BLOCK)?;
    let mut ctx = decode::context()?;
    ctx.init().map_err(decode::zstd_error)?;
    ctx.set_parameter(DParameter::WindowLogMax(MAX_WINDOW_LOG))
        .map_err(decode::zstd_error)?;
    let mut decoder = zio::Reader::new(input, SingleFrame(ctx));
    decoder.set_single_frame();
    let mut block = decode::buffer(BLOCK)?;
    let mut left = output;
    while left != 0 {
        let n = left.min(block.len());
        decoder.read_exact(&mut block[..n])?;
        destination.write_all(&block[..n])?;
        left -= n;
    }
    crate::require_eof(&mut decoder)?;
    let input = decoder.into_inner();
    let (prefix, tail) = input.get_ref().get_ref();
    if !input.buffer().is_empty() || !prefix.is_empty() || tail.limit() != 0 {
        return Err(invalid("STORED packet must contain exactly one frame"));
    }
    Ok(())
}

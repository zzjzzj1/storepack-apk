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
    with_decoder(
        source,
        output,
        compressed,
        MAX_WINDOW_LOG,
        |_| Ok(()),
        |decoder, _| {
            let mut block = decode::buffer(BLOCK)?;
            let mut left = output;
            while left != 0 {
                let n = left.min(block.len());
                decoder.read_exact(&mut block[..n])?;
                destination.write_all(&block[..n])?;
                left -= n;
            }
            Ok(())
        },
    )
}

/// Read exactly one checksummed frame. The consumer must exhaust its decoded
/// payload, including any inner record headers, before this call succeeds.
/// Acquire any shared budget after the fixed-size prefix, before allocating
/// decoder buffers. Keep the reservation through the final checksum read.
pub(crate) fn with_decoder<R>(
    source: &mut impl Read,
    output: usize,
    compressed: usize,
    max_window_log: u32,
    prepare: impl FnOnce(usize) -> Result<R>,
    consume: impl FnOnce(&mut dyn Read, &R) -> Result<()>,
) -> Result<()> {
    let mut prefix = [0; PREFIX];
    let prefix = &mut prefix[..compressed.min(PREFIX)];
    source.read_exact(prefix)?;
    let window = window_size(prefix, output)?;
    if window > 1 << max_window_log {
        return Err(invalid("streaming window exceeds packet limit"));
    }
    let reservation = prepare(window)?;
    let tail = source.take((compressed - prefix.len()) as u64);
    let input = decode::Buffered::new((&*prefix).chain(tail), BLOCK)?;
    let mut ctx = decode::context()?;
    ctx.init().map_err(decode::zstd_error)?;
    ctx.set_parameter(DParameter::WindowLogMax(max_window_log))
        .map_err(decode::zstd_error)?;
    let mut decoder = zio::Reader::new(input, SingleFrame(ctx));
    decoder.set_single_frame();
    consume(&mut decoder, &reservation)?;
    crate::require_eof(&mut decoder)?;
    let input = decoder.into_inner();
    let (prefix, tail) = input.get_ref().get_ref();
    if !input.buffer().is_empty() || !prefix.is_empty() || tail.limit() != 0 {
        return Err(invalid("streaming packet must contain exactly one frame"));
    }
    Ok(())
}

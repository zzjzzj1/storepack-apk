//! Synchronous Brotli binding. A group is a single standard stream; the
//! decoder cannot consume bytes belonging to a following HTTP range.
use crate::bytes::{invalid, Result};
use brotlic_sys as br;
use std::{
    alloc::{alloc, dealloc, Layout},
    ffi::c_void,
    io::{self, Read},
    ptr,
};

const INPUT: usize = 128 << 10;
const ALIGN: usize = 16;

pub(crate) fn compress(src: &[u8], quality: u32) -> Result<Vec<u8>> {
    // SAFETY: this function only computes an upper bound.
    let mut n = unsafe { br::BrotliEncoderMaxCompressedSize(src.len()) };
    if n == 0 {
        return Err(invalid("Brotli input is too large"));
    }
    let mut output = super::directory::allocated(n)?;
    let log = src
        .len()
        .saturating_add(16)
        .ilog2()
        .saturating_add(1)
        .clamp(10, 24);
    // SAFETY: input and output are disjoint, and n never exceeds the
    // reserved buffer capacity. The encoder initializes the returned prefix.
    unsafe {
        if br::BrotliEncoderCompress(
            quality as i32,
            log as i32,
            br::BrotliEncoderMode_BROTLI_MODE_GENERIC,
            src.len(),
            src.as_ptr(),
            &mut n,
            output.as_mut_ptr(),
        ) == 0
            || n > output.capacity()
        {
            return Err(invalid("Brotli group encoding failed"));
        }
        output.set_len(n);
    }
    Ok(output)
}

// A stream owns one of these on its calling thread. Every allocation is
// charged, including the aligned header used to recover its exact Layout.
struct Quota {
    limit: usize,
    used: usize,
    denied: bool,
}
extern "C" fn allocate(ctx: *mut c_void, bytes: usize) -> *mut c_void {
    // SAFETY: callbacks are private to with_decoder, synchronous and serial.
    let q = unsafe { &mut *ctx.cast::<Quota>() };
    let size = bytes.max(1).saturating_add(ALIGN);
    if size > q.limit - q.used {
        q.denied = true;
        return ptr::null_mut();
    }
    let Ok(layout) = Layout::from_size_align(size, ALIGN) else {
        q.denied = true;
        return ptr::null_mut();
    };
    // SAFETY: size is positive. Leave a full aligned word before the C payload.
    unsafe {
        let block = alloc(layout);
        if block.is_null() {
            q.denied = true;
            return ptr::null_mut();
        }
        block.cast::<usize>().write(size);
        q.used += size;
        block.add(ALIGN).cast()
    }
}
extern "C" fn free(ctx: *mut c_void, address: *mut c_void) {
    if address.is_null() {
        return;
    }
    // SAFETY: libbrotli releases only live pointers returned by allocate.
    // Their allocation header and the quota outlive the decoder instance.
    unsafe {
        let q = &mut *ctx.cast::<Quota>();
        let base = address.cast::<u8>().sub(ALIGN);
        let size = base.cast::<usize>().read();
        q.used -= size;
        dealloc(base, Layout::from_size_align_unchecked(size, ALIGN));
    }
}
struct State(*mut br::BrotliDecoderState);
impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: the instance is uniquely owned and cannot escape with_decoder.
        unsafe { br::BrotliDecoderDestroyInstance(self.0) }
    }
}

struct Reader<'a> {
    state: State,
    source: &'a mut dyn Read,
    input: Vec<u8>,
    start: usize,
    end: usize,
    left: usize,
    need_input: bool,
    finished: bool,
    checksum: crc32fast::Hasher,
}

impl Read for Reader<'_> {
    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        if out.is_empty() || self.finished {
            return Ok(0);
        }
        loop {
            if self.need_input {
                if self.left == 0 || self.start != self.end {
                    return Err(invalid("truncated Brotli stream"));
                }
                let len = self.left.min(self.input.len());
                let n = self.source.read(&mut self.input[..len])?;
                if n == 0 || n > len {
                    return Err(invalid("truncated Brotli payload"));
                }
                self.checksum.update(&self.input[..n]);
                self.start = 0;
                self.end = n;
                self.left -= n;
            }
            let mut remaining = self.end - self.start;
            let mut input = self.input[self.start..self.end].as_ptr();
            let mut available = out.len();
            let mut output = out.as_mut_ptr();
            // SAFETY: the decoder exclusively owns its state. Both slices
            // remain valid for this call and have exactly the supplied sizes.
            let status = unsafe {
                br::BrotliDecoderDecompressStream(
                    self.state.0,
                    &mut remaining,
                    &mut input,
                    &mut available,
                    &mut output,
                    ptr::null_mut(),
                )
            };
            self.start = self.end - remaining;
            let written = out.len() - available;
            self.need_input = false;
            match status {
                br::BrotliDecoderResult_BROTLI_DECODER_RESULT_SUCCESS => {
                    if remaining != 0 || self.left != 0 {
                        return Err(invalid("trailing Brotli input"));
                    }
                    self.finished = true;
                }
                br::BrotliDecoderResult_BROTLI_DECODER_RESULT_NEEDS_MORE_INPUT => {
                    self.need_input = true
                }
                br::BrotliDecoderResult_BROTLI_DECODER_RESULT_NEEDS_MORE_OUTPUT if written != 0 => {
                }
                _ => return Err(invalid("invalid Brotli payload")),
            }
            if written > 0 || self.finished {
                return Ok(written);
            }
        }
    }
}

pub(super) fn with_decoder(
    source: &mut impl Read,
    packed: usize,
    checksum: u32,
    limit: usize,
    consume: impl FnOnce(&mut dyn Read) -> Result<()>,
) -> Result<()> {
    let mut quota = Quota {
        limit: limit
            .checked_sub(INPUT)
            .ok_or_else(|| invalid("invalid Brotli budget"))?,
        used: 0,
        denied: false,
    };
    let run = || -> Result<()> {
        // SAFETY: quota has a stable address until this scope returns. Drop
        // order destroys the decoder (including on unwind) before quota.
        let ptr = unsafe {
            br::BrotliDecoderCreateInstance(
                Some(allocate),
                Some(free),
                ptr::addr_of_mut!(quota).cast(),
            )
        };
        if ptr.is_null() {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        let state = State(ptr);
        // Prevent a transient allocation of both old and new history rings.
        // Large-window extensions are never enabled.
        // SAFETY: state was just created, and no decoding has started.
        if unsafe {
            br::BrotliDecoderSetParameter(
                ptr,
                br::BrotliDecoderParameter_BROTLI_DECODER_PARAM_DISABLE_RING_BUFFER_REALLOCATION,
                1,
            )
        } == 0
        {
            return Err(invalid("Brotli ring configuration failed"));
        }
        let mut reader = Reader {
            state,
            source,
            input: crate::decode::buffer(INPUT)?,
            start: 0,
            end: 0,
            left: packed,
            need_input: true,
            finished: false,
            checksum: crc32fast::Hasher::new(),
        };
        consume(&mut reader)?;
        if reader.read(&mut [0])? != 0 || !reader.finished || reader.checksum.finalize() != checksum
        {
            return Err(invalid("wrong Brotli output or checksum"));
        }
        Ok(())
    };
    let result = run();
    if quota.denied {
        return Err(io::ErrorKind::OutOfMemory.into());
    }
    debug_assert_eq!(quota.used, 0);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insufficient_decoder_space_is_recoverable() {
        // A tiny budget rejects the decoder state. A larger one admits
        // the state but cannot fit this stream's history ring.
        let data = vec![11u8; 2 << 20];
        let wire = compress(&data, 5).unwrap();
        let verify = |limit| {
            with_decoder(
                &mut wire.as_slice(),
                wire.len(),
                crc32fast::hash(&wire),
                limit,
                |src| {
                    assert_eq!(io::copy(src, &mut io::sink())?, data.len() as u64);
                    Ok(())
                },
            )
        };
        for limit in [INPUT, INPUT + (256 << 10)] {
            assert_eq!(
                verify(limit).unwrap_err().kind(),
                io::ErrorKind::OutOfMemory
            );
        }
        verify(crate::o4::DECODER_BUDGET).unwrap();
    }
}

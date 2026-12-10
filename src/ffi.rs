//! Minimal client ABI for measuring and linking the standalone decoder.
use crate::{format::Archive, Codec};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    slice,
};

fn ffi_result(f: impl FnOnce() -> std::io::Result<()>) -> i32 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => 0,
        Ok(Err(_)) => 1,
        Err(_) => 2,
    }
}

// SAFETY: The C caller supplies valid, nonoverlapping buffers for their full lengths.
#[no_mangle]
pub unsafe extern "C" fn apk_replay_output_size(
    wire: *const u8,
    len: usize,
    limit: usize,
    out: *mut usize,
) -> i32 {
    if wire.is_null() || out.is_null() || len > isize::MAX as usize {
        return 1;
    }
    ffi_result(|| {
        let bytes = unsafe { slice::from_raw_parts(wire, len) };
        let size = if bytes.starts_with(crate::packet::MAGIC) {
            crate::packet::Archive::parse(bytes, limit)?.size
        } else {
            Archive::parse(bytes, limit)?.directory.size
        };
        unsafe { *out = size };
        Ok(())
    })
}
#[no_mangle]
pub unsafe extern "C" fn apk_replay_restore(
    wire: *const u8,
    len: usize,
    dst: *mut u8,
    size: usize,
    threads: u32,
) -> i32 {
    if wire.is_null() || dst.is_null() || len > isize::MAX as usize || size > isize::MAX as usize {
        return 1;
    }
    ffi_result(|| {
        let wire = unsafe { slice::from_raw_parts(wire, len) };
        let dst = unsafe { slice::from_raw_parts_mut(dst, size) };
        Codec::new(threads as usize)?.restore_into(wire, dst)
    })
}

type ReadFn = unsafe extern "C" fn(*mut std::ffi::c_void, *mut u8, usize) -> isize;
type WriteFn = unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize) -> isize;

fn callback_count(value: isize, requested: usize) -> std::io::Result<usize> {
    let n = usize::try_from(value).map_err(|_| std::io::Error::other("stream callback failed"))?;
    if n > requested {
        return Err(crate::bytes::invalid(
            "stream callback returned an excessive count",
        ));
    }
    Ok(n)
}
struct CallbackReader(ReadFn, *mut std::ffi::c_void);
impl std::io::Read for CallbackReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        callback_count(
            unsafe { (self.0)(self.1, buf.as_mut_ptr(), buf.len()) },
            buf.len(),
        )
    }
}
struct CallbackWriter(WriteFn, *mut std::ffi::c_void);
impl std::io::Write for CallbackWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        callback_count(
            unsafe { (self.0)(self.1, buf.as_ptr(), buf.len()) },
            buf.len(),
        )
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
/// Callbacks execute on the calling thread and must respect the supplied slice length.
#[no_mangle]
pub unsafe extern "C" fn apk_replay_restore_stream(
    read: Option<ReadFn>,
    read_ctx: *mut std::ffi::c_void,
    write: Option<WriteFn>,
    write_ctx: *mut std::ffi::c_void,
    limit: u64,
    threads: u32,
    buffer_budget: usize,
    output_size: *mut u64,
) -> i32 {
    let (Some(read), Some(write)) = (read, write) else {
        return 1;
    };
    if output_size.is_null() {
        return 1;
    }
    ffi_result(|| {
        let codec = if buffer_budget == 0 {
            Codec::new(threads as usize)?
        } else {
            Codec::with_stream_budget(threads as usize, buffer_budget)?
        };
        let n = codec.restore_stream(
            CallbackReader(read, read_ctx),
            CallbackWriter(write, write_ctx),
            usize::try_from(limit).unwrap_or(usize::MAX),
        )?;
        unsafe {
            *output_size = n as u64;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::c_void, ptr};

    #[test]
    fn streaming_callback_errors_preserve_the_callers_size() {
        unsafe extern "C" fn read_fail(_: *mut c_void, _: *mut u8, _: usize) -> isize {
            -1
        }
        unsafe extern "C" fn read_excess(_: *mut c_void, _: *mut u8, n: usize) -> isize {
            n as isize + 1
        }
        unsafe extern "C" fn write(_: *mut c_void, _: *const u8, n: usize) -> isize {
            n as isize
        }
        for read in [read_fail as ReadFn, read_excess as ReadFn] {
            let mut size = u64::MAX;
            let code = unsafe {
                apk_replay_restore_stream(
                    Some(read),
                    ptr::null_mut(),
                    Some(write),
                    ptr::null_mut(),
                    1024,
                    1,
                    0,
                    &mut size,
                )
            };
            assert_ne!(code, 0);
            assert_eq!(size, u64::MAX);
        }
    }
}

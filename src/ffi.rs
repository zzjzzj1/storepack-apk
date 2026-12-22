//! Minimal client ABI for measuring and linking the standalone decoder.
use crate::{packet, Codec};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    slice,
};

#[cfg(all(unix, feature = "android-sdk"))]
mod android;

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
        let size = packet::Archive::parse(bytes, limit)?.size;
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

/// Borrow two valid regular file descriptors for the duration of the call.
#[cfg(unix)]
#[no_mangle]
pub unsafe extern "C" fn apk_replay_restore_fds(
    input_fd: std::ffi::c_int,
    output_fd: std::ffi::c_int,
    limit: u64,
    threads: u32,
    buffer_budget: usize,
    output_size: *mut u64,
) -> i32 {
    use std::{fs::File, os::fd::BorrowedFd};
    if input_fd < 0 || output_fd < 0 || output_size.is_null() {
        return 1;
    }
    ffi_result(|| {
        let source = File::from(unsafe { BorrowedFd::borrow_raw(input_fd) }.try_clone_to_owned()?);
        let destination =
            File::from(unsafe { BorrowedFd::borrow_raw(output_fd) }.try_clone_to_owned()?);
        let codec = client_codec(threads, buffer_budget)?;
        let n = codec.restore_file(
            &source,
            &destination,
            usize::try_from(limit).unwrap_or(usize::MAX),
        )?;
        unsafe { *output_size = n as u64 };
        Ok(())
    })
}

fn client_codec(threads: u32, budget: usize) -> std::io::Result<Codec> {
    if budget == 0 {
        Codec::new(threads as usize)
    } else {
        Codec::with_stream_budget(threads as usize, budget)
    }
}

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
        let codec = client_codec(threads, buffer_budget)?;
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
    fn foreign_magic_is_rejected_by_both_memory_entry_points() {
        let mut wire = [0u8; 16];
        let mut dst = [0u8; 1];
        for magic in [b"BADMAGIC", b"zzjzzh01", b"ZZJZZH00"] {
            wire[..8].copy_from_slice(magic);
            let mut size = usize::MAX;
            // SAFETY: both inputs and output locations are valid for each call.
            unsafe {
                assert_ne!(
                    apk_replay_output_size(wire.as_ptr(), wire.len(), 0, &mut size),
                    0
                );
                assert_ne!(
                    apk_replay_restore(wire.as_ptr(), wire.len(), dst.as_mut_ptr(), 0, 1),
                    0
                );
            }
            assert_eq!(size, usize::MAX);
        }
    }

    #[cfg(unix)]
    #[test]
    fn file_descriptor_api_preserves_ownership_and_returns_size_only_on_success() {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        let bytes = b"tail of a large STORED entry";
        let mut encoder = zstd::bulk::Compressor::new(1).unwrap();
        encoder.include_checksum(true).unwrap();
        let frame = encoder.compress(bytes).unwrap();
        let mut wire = packet::MAGIC.to_vec();
        wire.extend((bytes.len() as u64).to_le_bytes());
        wire.push(crate::packet::STORED);
        wire.extend((bytes.len() as u64).to_le_bytes());
        wire.extend((frame.len() as u64).to_le_bytes());
        wire.extend(frame);

        let mut size = 0;
        let mut output = vec![0; bytes.len()];
        unsafe {
            assert_eq!(
                apk_replay_output_size(wire.as_ptr(), wire.len(), bytes.len(), &mut size),
                0
            );
            assert_eq!(size, output.len());
            assert_eq!(
                apk_replay_restore(wire.as_ptr(), wire.len(), output.as_mut_ptr(), size, 2),
                0
            );
        }
        assert_eq!(output, bytes);
        let mut source = tempfile::tempfile().unwrap();
        source.write_all(&wire).unwrap();
        let mut dest = tempfile::tempfile().unwrap();
        let mut written = u64::MAX;
        let decode = |limit, n: &mut u64| unsafe {
            apk_replay_restore_fds(source.as_raw_fd(), dest.as_raw_fd(), limit, 2, 0, n)
        };
        assert_ne!(decode(size as u64 - 1, &mut written), 0);
        assert_eq!(written, u64::MAX);
        assert_eq!(decode(size as u64, &mut written), 0);
        assert_eq!(written, size as u64);
        output.clear();
        dest.read_to_end(&mut output).unwrap();
        assert_eq!(output, bytes);
    }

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

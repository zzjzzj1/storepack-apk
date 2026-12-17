//! Private entry points linked into libstorepack_jni. The C shim owns JNI
//! references and the error buffer for one blocking call. No pointer escapes.
use super::{client_codec, CallbackReader, CallbackWriter, ReadFn, WriteFn};
use crate::bytes::invalid;
use std::{
    ffi::{c_char, c_void, CStr, OsStr},
    fs::File,
    io::{self, Write},
    os::unix::ffi::OsStrExt,
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
};

// Java supplies upper bounds in long values. A 4 GiB default must not wrap
// to zero on ARMv7. Actual packet sizes are checked separately by the codec.
fn native_limit(bytes: u64) -> usize {
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

// A negative result indicates failure. Report an ASCII diagnostic that is
// always safe to pass to JNI ThrowNew, even for non-UTF8 filesystem errors.
unsafe fn run(error: *mut c_char, capacity: usize, f: impl FnOnce() -> io::Result<usize>) -> i64 {
    let result = catch_unwind(AssertUnwindSafe(f));
    if let Ok(Ok(n)) = result {
        return n as i64;
    }
    if capacity == 0 {
        return -1;
    }
    // Format directly into the caller's buffer. A failed allocation must not
    // require another allocation just to deliver the error through JNI.
    // SAFETY: the JNI shim supplies a writable array of capacity bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut(error.cast::<u8>(), capacity) };
    let mut dst = &mut bytes[..capacity - 1];
    match result {
        Ok(Err(e)) if e.kind() == io::ErrorKind::OutOfMemory => {
            let _ = dst.write_all(b"Not enough native memory for StorePack decoding");
        }
        Ok(Err(e)) => {
            let _ = write!(dst, "{e}");
        }
        Err(_) => {
            let _ = dst.write_all(b"StorePack decoder panicked");
        }
        Ok(Ok(_)) => unreachable!(),
    }
    let n = capacity - 1 - dst.len();
    for b in &mut bytes[..n] {
        if !(32..=126).contains(b) {
            *b = b'?';
        }
    }
    bytes[n] = 0;
    -1
}

// SAFETY: both paths are valid NUL-terminated strings during this call. The
// caller provides a separate writable error buffer of the indicated size.
#[no_mangle]
unsafe extern "C" fn storepack_sdk_file(
    src: *const c_char,
    dst: *const c_char,
    limit: u64,
    threads: u32,
    budget: u64,
    error: *mut c_char,
    capacity: usize,
) -> i64 {
    let src = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(src) }.to_bytes()));
    let dst = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(dst) }.to_bytes()));
    let restore = || {
        if dst.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "target APK already exists",
            ));
        }
        let file = File::open(src)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular APKR file",
            ));
        }
        let dir = dst
            .parent()
            .ok_or_else(|| invalid("missing target directory"))?;
        let temp = tempfile::NamedTempFile::new_in(dir)?;
        let codec = client_codec(threads, native_limit(budget))?;
        let n = codec.restore_file(&file, temp.as_file(), native_limit(limit))?;
        // The existence check above is only a fast path. Also protect against
        // another download publishing this name while decoding was in flight.
        if let Err(e) = temp.persist_noclobber(dst) {
            publish_on_legacy_storage(e, dst)?;
        }
        Ok(n)
    };
    unsafe { run(error, capacity, restore) }
}

// Older Android kernels may lack RENAME_NOREPLACE, and Android can deny
// tempfile's hard-link fallback even in app-private storage. Reserve the name
// exclusively *after* decoding. Only a completed file is made readable.
#[cold]
fn publish_on_legacy_storage(e: tempfile::PersistError, dst: &Path) -> io::Result<()> {
    use std::fs::{self, OpenOptions};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    if !matches!(
        e.error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
    ) {
        return Err(e.error);
    }
    // The caller owns the staging directory. Concurrent SDK publishers and
    // pre-existing files (including symlinks) are excluded by O_EXCL.
    let reservation = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o0)
        .open(dst)?;
    if let Err(failure) = e.file.persist(dst) {
        // Never remove an unrelated path on a failed rename.
        if let (Ok(ours), Ok(current)) = (reservation.metadata(), fs::symlink_metadata(dst)) {
            if ours.dev() == current.dev() && ours.ino() == current.ino() {
                let _ = fs::remove_file(dst);
            }
        }
        return Err(failure.error);
    }
    Ok(())
}

// SAFETY: callbacks and their shared context live for the duration of this
// call. They run serially on this thread. Error buffer as in storepack_sdk_file.
#[no_mangle]
unsafe extern "C" fn storepack_sdk_stream(
    read: ReadFn,
    write: WriteFn,
    ctx: *mut c_void,
    limit: u64,
    threads: u32,
    budget: u64,
    error: *mut c_char,
    capacity: usize,
) -> i64 {
    let restore = || {
        let codec = client_codec(threads, native_limit(budget))?;
        codec.restore_stream(
            CallbackReader(read, ctx),
            CallbackWriter(write, ctx),
            native_limit(limit),
        )
    };
    unsafe { run(error, capacity, restore) }
}

// SAFETY: the shim passes either a valid source path or a null pointer and a
// live read callback. The destination path, callback context and error buffer
// live for this synchronous call only. No Java callback runs on a worker.
#[no_mangle]
unsafe extern "C" fn storepack_sdk_segment(
    src: *const c_char,
    dst: *const c_char,
    read: ReadFn,
    ctx: *mut c_void,
    apk_offset: u64,
    limit: u64,
    threads: u32,
    budget: u64,
    error: *mut c_char,
    capacity: usize,
) -> i64 {
    let restore = || {
        let dst = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(dst) }.to_bytes()));
        // The download manager owns this file. Never create, truncate, rename
        // or unlink it, even when another segment fails at the same time.
        let output = File::options().write(true).open(dst)?;
        let codec = client_codec(threads, native_limit(budget))?;
        let limit = native_limit(limit);
        if src.is_null() {
            codec.restore_stream_segment(CallbackReader(read, ctx), &output, apk_offset, limit)
        } else {
            let path = OsStr::from_bytes(unsafe { CStr::from_ptr(src) }.to_bytes());
            codec.restore_file_segment(&File::open(path)?, &output, apk_offset, limit)
        }
    };
    unsafe { run(error, capacity, restore) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::ErrorKind, os::unix::fs::symlink};
    use tempfile::{tempdir, NamedTempFile, PersistError};

    #[test]
    fn native_diagnostics_are_bounded_and_nul_terminated() {
        let mut msg = [0xffu8; 64];
        let fail = || Err(io::Error::from(ErrorKind::OutOfMemory));
        // SAFETY: each call supplies a writable buffer of the specified size.
        unsafe {
            assert_eq!(run(msg.as_mut_ptr().cast(), msg.len(), fail), -1);
            assert!(msg.starts_with(b"Not enough native memory for StorePack decoding\0"));
            assert_eq!(run(msg.as_mut_ptr().cast(), 5, fail), -1);
            assert_eq!(&msg[..5], b"Not \0");
            assert_eq!(run(msg.as_mut_ptr().cast(), 1, fail), -1);
            assert_eq!(msg[0], 0);
            assert_eq!(run(std::ptr::null_mut(), 0, fail), -1);
            assert_eq!(
                run(msg.as_mut_ptr().cast(), msg.len(), || Err(invalid(
                    "a\0b\nc"
                ))),
                -1
            );
            assert!(msg.starts_with(b"a?b?c\0"));
        }
    }

    fn denied(dir: &Path) -> PersistError {
        let file = NamedTempFile::new_in(dir).unwrap();
        fs::write(file.path(), b"complete").unwrap();
        PersistError {
            error: ErrorKind::PermissionDenied.into(),
            file,
        }
    }

    #[test]
    fn legacy_publication_preserves_files_and_dangling_links() {
        let dir = tempdir().unwrap();
        let dst = dir.path().join("result.apk");
        let publish = || publish_on_legacy_storage(denied(dir.path()), &dst);
        publish().unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"complete");
        fs::write(&dst, b"existing").unwrap();
        assert_eq!(publish().unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dst).unwrap(), b"existing");
        fs::remove_file(&dst).unwrap();
        symlink("missing", &dst).unwrap();
        assert_eq!(publish().unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read_link(&dst).unwrap(), Path::new("missing"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn legacy_publication_removes_reservation_on_failure() {
        let dir = tempdir().unwrap();
        let dst = dir.path().join("result.apk");
        let error = denied(dir.path());
        fs::remove_file(error.file.path()).unwrap();
        let result = publish_on_legacy_storage(error, &dst);
        assert_eq!(result.unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

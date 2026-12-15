//! Private entry points linked into libstorepack_jni. The C shim owns JNI
//! references and the error buffer for one blocking call. No pointer escapes.
use super::{client_codec, CallbackReader, CallbackWriter, ReadFn, WriteFn};
use crate::{bytes::invalid, packet};
use std::{
    ffi::{c_char, c_void, CStr, OsStr},
    fs::File,
    io::{self, Read},
    os::unix::{ffi::OsStrExt, fs::FileExt},
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
};

fn check_magic(magic: &[u8; 8]) -> io::Result<()> {
    // Earlier formats may require a scratch file or unbounded groups. The
    // mobile API promises packet-based restoration even for untrusted input.
    if packet::version(magic).is_none() {
        return Err(invalid("expected StorePack APKRPL04 or APKRPL05"));
    }
    Ok(())
}

// Java supplies upper bounds in long values. A 4 GiB default must not wrap
// to zero on ARMv7. Actual packet sizes are checked separately by the codec.
fn native_limit(bytes: u64) -> usize {
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

// A negative result indicates failure. Report an ASCII diagnostic that is
// always safe to pass to JNI ThrowNew, even for non-UTF8 filesystem errors.
unsafe fn run(error: *mut c_char, capacity: usize, f: impl FnOnce() -> io::Result<usize>) -> i64 {
    let message = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(n)) => return n as i64,
        Ok(Err(e)) => e.to_string(),
        Err(_) => "StorePack decoder panicked".into(),
    };
    if capacity > 0 {
        // SAFETY: the JNI shim supplies a writable array of capacity bytes.
        let bytes = unsafe { std::slice::from_raw_parts_mut(error.cast::<u8>(), capacity) };
        let n = message.len().min(capacity - 1);
        for (out, b) in bytes[..n].iter_mut().zip(message.bytes()) {
            *out = if (32..=126).contains(&b) { b } else { b'?' };
        }
        bytes[n] = 0;
    }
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
        let mut magic = [0; 8];
        file.read_exact_at(&mut magic, 0)?;
        check_magic(&magic)?;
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
        .mode(0)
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
        let mut reader = CallbackReader(read, ctx);
        let mut magic = [0; 8];
        reader.read_exact(&mut magic)?;
        check_magic(&magic)?;
        let codec = client_codec(threads, native_limit(budget))?;
        codec.restore_stream(
            magic.as_slice().chain(reader),
            CallbackWriter(write, ctx),
            native_limit(limit),
        )
    };
    unsafe { run(error, capacity, restore) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::ErrorKind, os::unix::fs::symlink};
    use tempfile::{tempdir, NamedTempFile, PersistError};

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

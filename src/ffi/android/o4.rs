//! Java owns a positive session number, never a native address. Release
//! the registry lock before touching files or calling back into Java.
use super::{client_codec, invalid, native_limit, publish, run, CallbackReader, ReadFn};
use crate::{O4Index, O4Session};
use std::{
    ffi::{c_char, c_void, CStr, OsStr},
    fs::File,
    io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
    sync::{Arc, Mutex},
};
struct Sessions {
    next: usize,
    open: Vec<(usize, Arc<O4Session>)>,
}
static SESSIONS: Mutex<Sessions> = Mutex::new(Sessions {
    next: 0,
    open: Vec::new(),
});
fn lookup(handle: u64) -> io::Result<Arc<O4Session>> {
    SESSIONS
        .lock()
        .map_err(|_| invalid("O4 session unavailable"))?
        .open
        .iter()
        .find(|(id, _)| *id as u64 == handle)
        .map(|(_, s)| Arc::clone(s))
        .ok_or_else(|| invalid("closed O4 session"))
}

// SAFETY: the bridge supplies a live callback, C path and writable error
// buffer for the duration of this synchronous invocation.
#[no_mangle]
unsafe extern "C" fn storepack_sdk_to_file(
    read: ReadFn,
    ctx: *mut c_void,
    dst: *const c_char,
    limit: u64,
    threads: u32,
    budget: u64,
    error: *mut c_char,
    capacity: usize,
) -> i64 {
    let path = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(dst) }.to_bytes()));
    let restore = || {
        publish(path, |out| {
            client_codec(threads, native_limit(budget))?.restore_to_file(
                CallbackReader(read, ctx),
                out,
                native_limit(limit),
            )
        })
    };
    unsafe { run(error, capacity, restore) }
}

// SAFETY: both C paths are valid during the call. Only owned files and
// Rust state survive the call, never JNI references or the borrowed paths.
#[no_mangle]
unsafe extern "C" fn storepack_sdk_open_o4(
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
    let open = || {
        let mut header = File::open(src)?;
        let meta = header.metadata()?;
        if !meta.is_file() {
            return Err(invalid("expected an O4 index file"));
        }
        let index = O4Index::read(&mut header, native_limit(limit))?;
        if meta.len() != index.index_bytes() as u64 && meta.len() != index.archive_bytes() {
            return Err(invalid("incorrect O4 index length"));
        }
        let codec = client_codec(threads, native_limit(budget))?;
        let dst = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dst)?;
        let out = dst.metadata()?;
        if meta.dev() == out.dev() && meta.ino() == out.ino() {
            return Err(invalid("index and APK must be different files"));
        }
        let session = Arc::new(codec.open_o4_session(index, dst)?);
        let mut sessions = SESSIONS
            .lock()
            .map_err(|_| invalid("O4 session unavailable"))?;
        let id = sessions
            .next
            .checked_add(1)
            .filter(|&i| i as u64 <= i64::MAX as u64)
            .ok_or_else(|| invalid("session limit reached"))?;
        sessions
            .open
            .try_reserve(1)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        sessions.next = id;
        sessions.open.push((id, session));
        Ok(id)
    };
    unsafe { run(error, capacity, open) }
}

// SAFETY: read and ctx are only used on the thread entering the bridge.
// The session is borrowed via an Arc until all callback reads have returned.
#[no_mangle]
unsafe extern "C" fn storepack_sdk_groups(
    id: u64,
    first: u32,
    count: u32,
    read: ReadFn,
    ctx: *mut c_void,
    error: *mut c_char,
    capacity: usize,
) -> i64 {
    unsafe {
        run(error, capacity, || {
            lookup(id)?.restore_groups(first as usize, count as usize, CallbackReader(read, ctx))
        })
    }
}

// SAFETY: error points to the bridge's writable diagnostic buffer.
#[no_mangle]
unsafe extern "C" fn storepack_sdk_o4_action(
    id: u64,
    action: u32,
    group: u32,
    error: *mut c_char,
    capacity: usize,
) -> i64 {
    let perform = || match action {
        0 => {
            let mut registry = SESSIONS
                .lock()
                .map_err(|_| invalid("O4 session unavailable"))?;
            let n = registry
                .open
                .iter()
                .position(|(key, _)| *key as u64 == id)
                .ok_or_else(|| invalid("closed O4 session"))?;
            let removed = registry.open.swap_remove(n);
            drop(registry);
            drop(removed);
            Ok(0)
        }
        1 => Ok(lookup(id)?.index().groups().len()),
        2 => Ok(lookup(id)?.index().apk_bytes()),
        3 => Ok(usize::from(lookup(id)?.reuse_group(group as usize)?)),
        4 => lookup(id)?.finish(),
        5 => {
            lookup(id)?.sync_data()?;
            Ok(0)
        }
        _ => Err(invalid("unknown O4 session operation")),
    };
    unsafe { run(error, capacity, perform) }
}

//! Refuse one allocation in this integration-test binary. The hook is local
//! to the calling thread and is never part of the decoder or the Android AAR.
use apk_replay::{Codec, MIN_BUFFER_BUDGET};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    io::{self, Write},
    ptr,
};

thread_local! {
    static REFUSE: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

fn denied(bytes: usize) -> bool {
    REFUSE
        .try_with(|slot| {
            let (size, nth) = slot.get();
            if nth == 0 || bytes != size {
                return false;
            }
            slot.set((size, nth - 1));
            nth == 1
        })
        .unwrap_or(false)
}

struct TestAllocator;

// SAFETY: returning null is a permitted allocation failure. All other requests,
// including deallocation, are passed to System with their original layout.
unsafe impl GlobalAlloc for TestAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if denied(layout.size()) {
            ptr::null_mut()
        } else {
            unsafe { System.alloc(layout) }
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: TestAllocator = TestAllocator;

fn expect_oom(size: usize, nth: usize, restore: impl FnOnce() -> io::Result<usize>) {
    REFUSE.with(|slot| slot.set((size, nth)));
    let result = restore();
    let remaining = REFUSE.with(|slot| slot.replace((0, 0)));
    assert_eq!(remaining, (size, 0), "expected allocation was not reached");
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::OutOfMemory);
}

fn fixture(stored: bool) -> (Vec<u8>, Vec<u8>, usize) {
    let data = vec![123u8; 127 << 10];
    let mut compressor = zstd::bulk::Compressor::new(1).unwrap();
    compressor.include_checksum(true).unwrap();
    let frame = compressor.compress(&data).unwrap();
    let mut wire = b"ZZJZZH01".to_vec();
    wire.extend_from_slice(&(data.len() as u64).to_le_bytes());
    if stored {
        wire.push(68);
        wire.extend_from_slice(&(data.len() as u64).to_le_bytes());
        wire.extend_from_slice(&(frame.len() as u64).to_le_bytes());
    } else {
        wire.push(0);
        for n in [data.len(), data.len(), frame.len()] {
            wire.extend_from_slice(&(n as u32).to_le_bytes());
        }
    }
    wire.extend_from_slice(&frame);
    (wire, data, frame.len())
}

#[test]
fn stream_buffers_return_oom_and_allow_retry() {
    let codec = Codec::with_stream_budget(1, MIN_BUFFER_BUDGET).unwrap();
    for stored in [false, true] {
        let (wire, expected, frame) = fixture(stored);
        let sites = if stored {
            [(128 << 10, 1), (128 << 10, 2)]
        } else {
            [(frame, 1), (expected.len(), 1)]
        };
        for (size, nth) in sites {
            expect_oom(size, nth, || {
                codec.restore_stream(wire.as_slice(), io::sink(), expected.len())
            });
            let mut out = Vec::new();
            codec
                .restore_stream(wire.as_slice(), &mut out, expected.len())
                .unwrap();
            assert_eq!(out, expected);
        }
    }
}

#[test]
#[cfg(unix)]
fn regular_file_does_not_allocate_a_stream_pre_read_buffer() {
    let codec = Codec::new(4).unwrap();
    let (wire, expected, _) = fixture(false);
    let mut src = tempfile::tempfile().unwrap();
    src.write_all(&wire).unwrap();
    let dst = tempfile::tempfile().unwrap();
    REFUSE.with(|slot| slot.set((8192, 1)));
    let result = codec.restore_file(&src, &dst, expected.len());
    let remaining = REFUSE.with(|slot| slot.replace((0, 0)));
    assert_eq!(remaining, (8192, 1));
    assert_eq!(result.unwrap(), expected.len());
    let mut out = Vec::new();
    io::copy(&mut &dst, &mut out).unwrap();
    assert_eq!(out, expected);
}

#[test]
fn prediction_table_allocation_is_fallible() {
    // A complete fixed-Huffman empty block and the initial zero-length
    // prediction run. The other four correction columns are empty.
    let body = [1u8, 0, 1, 4, 3, 0, 0, 0, 1, 0, 0, 0, 0, 0];
    let mut compressor = zstd::bulk::Compressor::new(1).unwrap();
    compressor.include_checksum(true).unwrap();
    let frame = compressor.compress(&body).unwrap();
    let mut wire = b"ZZJZZH01".to_vec();
    wire.extend(2u64.to_le_bytes());
    wire.push(70);
    for n in [2, body.len(), frame.len(), 0, body.len()] {
        wire.extend((n as u32).to_le_bytes());
    }
    wire.extend(frame);
    let codec = Codec::new(1).unwrap();
    expect_oom(384 << 10, 1, || {
        codec.restore_stream(&wire[..], io::sink(), 2)
    });
    let mut out = Vec::new();
    codec.restore_stream(&wire[..], &mut out, 2).unwrap();
    assert_eq!(out, [3, 0]);
}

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
    // Final empty fixed block, terminal rANS state, no active rows or
    // references, followed by the structured span list prefix.
    let mut body = vec![1, 0xa0, 1, 4, 3, 0, 0, 0, 8];
    body.extend((1u64 << 32).to_le_bytes());
    body.extend([0, 0, 0, 0, 0x81]);
    let mut compressor = zstd::bulk::Compressor::new(1).unwrap();
    compressor.include_checksum(true).unwrap();
    let frame = compressor.compress(&body).unwrap();
    let mut wire = b"ZZJZZH01".to_vec();
    wire.extend(2u64.to_le_bytes());
    wire.push(70);
    for n in [2, body.len(), frame.len(), 0, body.len() - 1] {
        wire.extend((n as u32).to_le_bytes());
    }
    wire.extend(frame);
    let codec = Codec::new(1).unwrap();
    // The first 32 KiB allocation is the entropy table. The second
    // is the short-reference ring. Long links and heads are separate.
    for (n, nth) in [(32, 1), (32, 2), (128, 1), (256, 1)] {
        expect_oom(n << 10, nth, || {
            codec.restore_stream(&wire[..], io::sink(), 2)
        });
    }
    let mut out = Vec::new();
    codec.restore_stream(&wire[..], &mut out, 2).unwrap();
    assert_eq!(out, [3, 0]);
}

#[test]
fn grouped_decoder_and_record_allocation_failures_allow_retry() {
    let n = 111 << 10;
    let mut body = vec![0u8];
    body.extend((n as u32).to_le_bytes());
    body.extend((n as u32).to_le_bytes());
    body.resize(n + 9, 77);
    let mut compressor = zstd::bulk::Compressor::new(1).unwrap();
    compressor.include_checksum(true).unwrap();
    let frame = compressor.compress(&body).unwrap();
    let mut wire = b"ZZJZZH01".to_vec();
    wire.extend((n as u64).to_le_bytes());
    wire.push(72);
    for value in [n, body.len(), frame.len()] {
        wire.extend((value as u64).to_le_bytes());
    }
    wire.extend(frame);
    let codec = Codec::new(4).unwrap();
    for size in [128 << 10, n] {
        expect_oom(size, 1, || codec.restore_stream(&wire[..], io::sink(), n));
        let mut data = Vec::new();
        codec.restore_stream(&wire[..], &mut data, n).unwrap();
        assert_eq!(data, &body[9..]);
    }
}

#[test]
fn large_o2_frame_loads_on_caller_and_replays_on_worker() {
    // The test allocator rejects only allocations on the submitting thread.
    // Pick a distinct length below the threshold for anonymous mappings.
    const N: usize = 111 << 10;
    let mut records = Vec::new();
    for n in [1u32, N as u32] {
        records.push(69);
        let mut body = vec![0x81, 0]; // Raw span in a structured layout.
        let mut size = n;
        while size >= 128 {
            body.push(size as u8 | 128);
            size >>= 7;
        }
        body.push(size as u8);
        body.resize(body.len() + n as usize, 42);
        for len in [n, body.len() as u32, 0, 0] {
            records.extend(len.to_le_bytes());
        }
        records.extend(body);
    }
    let mut z = zstd::bulk::Compressor::new(1).unwrap();
    z.include_checksum(true).unwrap();
    let payload = z.compress(&records).unwrap();
    let mut wire = b"ZZJZZH01".to_vec();
    wire.extend((N as u64 + 1).to_le_bytes());
    wire.push(71);
    for len in [N + 1, records.len(), payload.len()] {
        wire.extend((len as u64).to_le_bytes());
    }
    wire.extend(payload);
    let serial = Codec::new(1).unwrap();
    let parallel = Codec::new(4).unwrap();
    expect_oom(N, 1, || serial.restore_stream(&wire[..], io::sink(), N + 1));
    expect_oom(N + 5, 1, || {
        parallel.restore_stream(&wire[..], io::sink(), N + 1)
    });
    REFUSE.with(|slot| slot.set((N, 1)));
    let result = parallel.restore_stream(&wire[..], io::sink(), N + 1);
    let remaining = REFUSE.with(|slot| slot.replace((0, 0)));
    assert_eq!(result.unwrap(), N + 1);
    assert_eq!(remaining, (N, 1), "second record ran on the caller");

    #[cfg(unix)]
    {
        let mut src = tempfile::tempfile().unwrap();
        src.write_all(&wire).unwrap();
        let dst = tempfile::tempfile().unwrap();
        expect_oom(N + 5, 1, || parallel.restore_file(&src, &dst, N + 1));
        dst.set_len(0).unwrap();
        let n = parallel.restore_file(&src, &dst, N + 1).unwrap();
        assert_eq!(n, N + 1);
        let mut restored = Vec::new();
        io::copy(&mut &dst, &mut restored).unwrap();
        assert_eq!(restored, vec![42; N + 1]);
    }
}

fn check_structured_allocation(plan: &[u8], expected: &[u8], allocation: usize) {
    let mut z = zstd::bulk::Compressor::new(1).unwrap();
    z.include_checksum(true).unwrap();
    let compressed = z.compress(plan).unwrap();
    let mut wire = b"ZZJZZH01".to_vec();
    wire.extend((expected.len() as u64).to_le_bytes());
    wire.push(69);
    for n in [expected.len(), plan.len(), compressed.len()] {
        assert_ne!(n, allocation);
        wire.extend((n as u32).to_le_bytes());
    }
    wire.extend(compressed);
    let codec = Codec::new(1).unwrap();
    expect_oom(allocation, 1, || {
        codec.restore_stream(&wire[..], io::sink(), expected.len())
    });
    let mut out = Vec::new();
    codec
        .restore_stream(&wire[..], &mut out, expected.len())
        .unwrap();
    assert_eq!(out, expected);
}

#[test]
fn arm64_label_allocation_fails_cleanly_and_can_retry() {
    // Base address, seven labels (0..6), three empty operand columns and code.
    let mut text = vec![4, 0, 0, 0, 0, 8, 7, 0, 1, 1, 1, 1, 1, 1, 0, 0, 0, 76];
    let mut expected = Vec::new();
    for i in 0u32..19 {
        text.extend((0x9400_0000 | (i % 7 + 1)).to_le_bytes());
        expected.extend((0x9400_0000 | ((i % 7).wrapping_sub(i) & 0x03ff_ffff)).to_le_bytes());
    }
    let mut body = vec![0x81, 32, 76, text.len() as u8];
    body.extend(text);
    check_structured_allocation(&body, &expected, 7 * 4);
}

#[test]
fn dex_owner_index_allocation_fails_cleanly_and_can_retry() {
    // One class with no members, followed by an unreferenced empty code_item.
    let mut first = vec![0; 144];
    first[96] = 1;
    first[100] = 112;
    first[112 + 24] = 144;
    let mut plan = vec![0x81, 0, 0x90, 1];
    plan.extend_from_slice(&first);
    let mut members = vec![1, 0];
    members.extend([0; 10]);
    plan.extend([16, 4, members.len() as u8]);
    plan.extend(members);
    let mut code = vec![1];
    // Header, debug and length streams, empty exceptions, eleven
    // operand subcolumns, six pool tables and nine member dictionaries.
    code.extend([2, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 1, 0, 0, 0]);
    code.push(11);
    code.extend([0; 11]);
    for _ in 0..6 {
        code.extend([2, 0, 0]);
    }
    for _ in 0..9 {
        code.extend([1, 0]);
    }
    plan.extend([17, 16, code.len() as u8]);
    plan.extend(code);
    first.resize(164, 0);
    check_structured_allocation(&plan, &first, 1 << 18);
}

#[cfg(unix)]
#[test]
fn o4_directory_and_brotli_input_oom_allow_retry() {
    use apk_replay::O4Options;
    use std::os::unix::fs::FileExt;

    // Empty ZIP with a large opaque prefix, saved as one raw record.
    let mut expected = vec![31u8; 97 << 10];
    expected.extend_from_slice(b"PK\x05\x06");
    expected.extend_from_slice(&[0; 18]);
    let codec = Codec::new(1).unwrap();
    let (wire, _) = codec
        .pack_o4(
            &expected,
            O4Options {
                quality: 3,
                ..Default::default()
            },
        )
        .unwrap();
    let table_bytes = u32::from_le_bytes(wire[17..21].try_into().unwrap()) as usize;
    let mut src = tempfile::tempfile().unwrap();
    src.write_all(&wire).unwrap();
    let dst = tempfile::tempfile().unwrap();
    for size in [table_bytes, 128 << 10] {
        expect_oom(size, 1, || codec.restore_file(&src, &dst, expected.len()));
        // Whole-file callers discard the incomplete file before retrying.
        dst.set_len(0).unwrap();
    }
    codec.restore_file(&src, &dst, expected.len()).unwrap();
    let mut actual = vec![0u8; expected.len()];
    dst.read_exact_at(&mut actual, 0).unwrap();
    assert!(actual == expected);
}

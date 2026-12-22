use super::{deflate, packets, zip_named};
use apk_replay::{Codec, Optimization, PackOptions, MIN_BUFFER_BUDGET};
use std::io::{self, Read, Write};

fn o2(codec: &Codec, apk: &[u8]) -> Vec<u8> {
    codec
        .pack_with_optimization(
            apk,
            PackOptions {
                level: 3,
                chunk_stored: false,
            },
            Optimization::O2,
        )
        .unwrap()
        .0
}

#[test]
fn opt_in_and_opaque_entries() {
    let raw = b"unrelated payload".repeat(8000);
    let compressed = deflate(&raw, 6);
    let apk = zip_named(&[(8, &compressed, raw.len() as u32)], &[b"assets/data"]);
    let c = Codec::new(2).unwrap();
    let default = c.pack(&apk, 3).unwrap().0;
    for policy in [Optimization::O1, Optimization::O2] {
        let opts = PackOptions {
            level: 3,
            ..PackOptions::default()
        };
        assert_eq!(
            c.pack_with_optimization(&apk, opts, policy).unwrap().0,
            default
        );
    }
    let bad = zip_named(
        &[(8, &compressed, raw.len() as u32), (0, b"opaque", 6)],
        &[b"assets/test.DEX", b"lib/arm64-v8a/test.so"],
    );
    let wire = o2(&c, &bad);
    assert_eq!(
        packets(&wire)
            .iter()
            .filter(|p| p.1 == compressed.len() || p.1 == 6)
            .count(),
        2
    );
    assert_eq!(c.restore(&wire, bad.len()).unwrap(), bad);
}

fn le32(data: &mut [u8], at: usize, n: usize) {
    data[at..at + 4].copy_from_slice(&(n as u32).to_le_bytes());
}
pub(super) fn dex(count: usize, tail: usize) -> Vec<u8> {
    // A string-id table and MUTF-8 strings with long shared prefixes.
    let mut d = vec![0; 112 + 4 * count];
    d[..8].copy_from_slice(b"dex\n039\0");
    le32(&mut d, 36, 112);
    le32(&mut d, 40, 0x12345678);
    le32(&mut d, 56, count);
    le32(&mut d, 60, 112);
    let strings = d.len();
    for i in 0..count {
        let at = d.len();
        le32(&mut d, 112 + i * 4, at);
        let s = format!(
            "Lcom/example/package/Feature{:06}{};",
            i,
            "a".repeat(i % 29)
        );
        d.push(s.len() as u8);
        d.extend(s.as_bytes());
        d.push(0);
    }
    d.resize(d.len().next_multiple_of(4), 0);
    let map = d.len();
    le32(&mut d, 52, map);
    d.extend(4u32.to_le_bytes());
    for (id, n, at) in [
        (0u32, 1, 0),
        (1, count, 112),
        (0x2002, count, strings),
        (0x1000, 1, map),
    ] {
        d.extend(id.to_le_bytes());
        d.extend((n as u32).to_le_bytes());
        d.extend((at as u32).to_le_bytes());
    }
    let mut rng = 17u32;
    for _ in 0..tail / 4 {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        d.extend(rng.to_le_bytes());
    }
    let n = d.len();
    le32(&mut d, 32, n);
    d
}

pub(super) fn arm64(words: usize) -> Vec<u8> {
    // ELF64 with a single executable SHT_PROGBITS section. Multiple B/BL
    // instructions share a destination; ADRP is immediately followed by ADD.
    let mut d = vec![0; 192];
    d[..6].copy_from_slice(b"\x7fELF\x02\x01");
    d[18] = 183;
    d[40] = 64;
    d[58] = 64;
    d[60] = 2;
    d[128 + 4] = 1;
    d[128 + 8] = 4;
    d[128 + 24] = 192;
    le32(&mut d, 128 + 32, words * 4);
    for i in 0..words as u32 {
        let w = match i % 6 {
            0 => 0x9400_0000 | (0u32.wrapping_sub(i) & 0x03ff_ffff),
            1 => 0x1400_0000 | (0u32.wrapping_sub(i) & 0x03ff_ffff),
            2 => 0x9000_0001 | (((i >> 10) & 3) << 29),
            3 => 0x9100_0021 | ((i & 4095) << 10),
            4 => 0x9400_0000 | (4u32.wrapping_sub(i) & 0x03ff_ffff),
            _ => 0xd65f_03c0,
        };
        d.extend(w.to_le_bytes());
    }
    d
}

pub(super) fn check_all(codec: &Codec, apk: &[u8], wire: &[u8]) {
    assert_eq!(codec.restore(wire, apk.len()).unwrap(), apk);
    super::split::check_individual_frames(codec, apk, wire);
    let mut dst = vec![0; apk.len()];
    codec.restore_into(wire, &mut dst).unwrap();
    assert_eq!(dst, apk);
    assert_eq!(codec.restore_profiled(wire, apk.len()).unwrap().0, apk);
    dst.clear();
    codec.restore_stream(wire, &mut dst, apk.len()).unwrap();
    assert_eq!(dst, apk);
    #[cfg(unix)]
    {
        let mut source = tempfile::tempfile().unwrap();
        source.write_all(wire).unwrap();
        let mut file = tempfile::tempfile().unwrap();
        assert_eq!(
            codec.restore_file(&source, &file, apk.len()).unwrap(),
            apk.len()
        );
        dst.clear();
        file.read_to_end(&mut dst).unwrap();
        assert_eq!(dst, apk);
    }
}

#[test]
fn real_filters_for_stored_and_deflated_dex_and_so() {
    let d = dex(8000, 0);
    let a = arm64(65000);
    let zd = deflate(&d, 0);
    let za = deflate(&a, 0);
    let apk = zip_named(
        &[
            (0, &d, d.len() as u32),
            (0, &a, a.len() as u32),
            (8, &zd, d.len() as u32),
            (8, &za, a.len() as u32),
        ],
        &[
            b"classes.dex",
            b"lib/arm64-v8a/a.so",
            b"classes2.dex",
            b"assets/OTHER.SO",
        ],
    );
    let c = Codec::with_stream_budget(4, MIN_BUFFER_BUDGET).unwrap();
    let wire = o2(&c, &apk);
    let frames: Vec<_> = packets(&wire).into_iter().map(|v| (v.0, v.1)).collect();
    for (mode, n) in [(69, d.len()), (69, a.len()), (70, zd.len()), (70, za.len())] {
        assert!(
            frames.contains(&(mode, n)),
            "expected {mode}/{n}, got {frames:?}"
        );
    }
    assert_eq!(wire, o2(&Codec::new(1).unwrap(), &apk));
    check_all(&c, &apk, &wire);
    assert!(c.restore(&wire, apk.len() - 1).is_err());
    let mut corrupt = wire.clone();
    let middle = corrupt.len() / 2;
    corrupt[middle] ^= 0x40;
    assert!(c
        .restore_stream(&corrupt[..], io::sink(), apk.len())
        .is_err());
    assert!(c
        .restore_stream(&wire[..wire.len() - 1], io::sink(), apk.len())
        .is_err());
}

#[test]
fn repeated_arm_opcodes_with_varying_displacements_use_operand_columns() {
    let mut lib = arm64(32768);
    let mut seed = 0x6456_8e47u32;
    for (index, word) in lib[192..].as_chunks_mut::<4>().0.iter_mut().enumerate() {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let offset = (seed & 127).wrapping_sub(64) & 0x7ffff;
        let condition = (index % 14) as u32;
        *word = (0x5400_0000 | (offset << 5) | condition).to_le_bytes();
    }
    let raw = deflate(&lib, 0);
    let apk = zip_named(
        &[(0, &lib, lib.len() as u32), (8, &raw, lib.len() as u32)],
        &[b"lib/arm64-v8a/a.so", b"assets/b.so"],
    );
    let codec = Codec::with_stream_budget(4, MIN_BUFFER_BUDGET).unwrap();
    let packed = o2(&codec, &apk);
    let frames = packets(&packed);
    assert_eq!(frames.len(), 5);
    assert_eq!((frames[1].0, frames[3].0), (69, 70));
    let plan = zstd::bulk::decompress(frames[1].2, 16 << 20).unwrap();
    // The ELF header stays raw (tag 0, length 192), then follows split text.
    let mut prefix = vec![0x81, 0, 0xc0, 1];
    prefix.extend_from_slice(&lib[..192]);
    prefix.push(34);
    assert!(plan.starts_with(&prefix));
    assert_eq!(packed, o2(&Codec::new(1).unwrap(), &apk));
    check_all(&codec, &apk, &packed);
}

#[test]
fn large_entry_is_one_frame_and_emits_before_the_frame_is_complete() {
    use std::cell::Cell;
    let d = dex(2048, 13 << 20);
    let apk = zip_named(&[(0, &d, d.len() as u32)], &[b"classes.dex"]);
    let c = Codec::with_stream_budget(4, MIN_BUFFER_BUDGET).unwrap();
    let wire = o2(&c, &apk);
    let frames = packets(&wire);
    assert_eq!(frames.len(), 3);
    assert_eq!((frames[1].0, frames[1].1), (71, d.len()));
    let frame_end = 16 + 13 + frames[0].2.len() + 25 + frames[1].2.len();
    let read = Cell::new(0);
    let mut early = false;
    let mut consumed = 0;
    struct Source<'a>(&'a [u8], &'a Cell<usize>);
    impl Read for Source<'_> {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            let k = dst.len().min(8191);
            let n = self.0.read(&mut dst[..k])?;
            self.1.set(self.1.get() + n);
            Ok(n)
        }
    }
    struct Output<F>(F);
    impl<F: FnMut(&[u8])> Write for Output<F> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            (self.0)(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let sink = Output(|data: &[u8]| {
        assert_eq!(data, &apk[consumed..consumed + data.len()]);
        consumed += data.len();
        if consumed > frames[0].1 && read.get() < frame_end {
            early = true;
        }
    });
    c.restore_stream(Source(&wire, &read), sink, apk.len())
        .unwrap();
    assert_eq!(consumed, apk.len());
    assert!(early);
    check_all(&c, &apk, &wire);
}

fn wire_record(mode: u8, data: &[u8], size: usize, plain: usize, corrections: usize) -> Vec<u8> {
    let mut z = zstd::bulk::Compressor::new(1).unwrap();
    z.include_checksum(true).unwrap();
    let frame = z.compress(data).unwrap();
    let mut wire = b"ZZJZZH01".to_vec();
    wire.extend((size as u64).to_le_bytes());
    wire.push(mode);
    for (i, n) in [size, data.len(), frame.len()].into_iter().enumerate() {
        if mode == 68 && i == 1 {
            continue;
        }
        if matches!(mode, 68 | 71 | 72) {
            wire.extend((n as u64).to_le_bytes());
        } else {
            wire.extend((n as u32).to_le_bytes());
        }
    }
    if mode == 70 {
        wire.extend((plain as u32).to_le_bytes());
        wire.extend((corrections as u32).to_le_bytes());
    }
    wire.extend(frame);
    wire
}

fn raw_record(data: &[u8]) -> Vec<u8> {
    let size = data.len() as u32;
    let mut record = vec![0];
    for field in [size, size, 0, 0] {
        record.extend(field.to_le_bytes());
    }
    record.extend(data);
    record
}

#[test]
fn record_queues_preserve_order_across_frame_boundaries_and_segment_offsets() {
    // Begin the archive with a large-entry frame. Later ones occur while
    // ordinary frames are in flight. Vary record lengths and wrap the queue.
    let mut data = Vec::new();
    let mut wire = b"ZZJZZH01".to_vec();
    wire.extend(0u64.to_le_bytes());
    for (i, mode) in [71, 71, 0, 0, 0, 71, 68, 71, 0].into_iter().enumerate() {
        let start = data.len();
        let mut payload = Vec::new();
        if mode == 71 {
            for k in 0..19 {
                let n = if k % 4 == 1 { 145_901 } else { 3 + k };
                let bytes = vec![(i * 19 + k) as u8; n];
                data.extend_from_slice(&bytes);
                payload.extend(raw_record(&bytes));
            }
        } else {
            payload.resize(i * 4000, i as u8);
            data.extend_from_slice(&payload);
        }
        let frame = wire_record(mode, &payload, data.len() - start, 0, 0);
        wire.extend_from_slice(&frame[16..]);
    }
    wire[8..16].copy_from_slice(&(data.len() as u64).to_le_bytes());
    for codec in [
        Codec::new(1).unwrap(),
        Codec::with_stream_budget(2, MIN_BUFFER_BUDGET).unwrap(),
        Codec::new(4).unwrap(),
    ] {
        let mut out = Vec::new();
        codec
            .restore_stream(&wire[..], &mut out, data.len())
            .unwrap();
        assert_eq!(out, data);
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            let mut src = tempfile::tempfile().unwrap();
            src.write_all(&wire).unwrap();
            for file in [false, true] {
                let dst = tempfile::tempfile().unwrap();
                dst.write_all_at(b"start", 0).unwrap();
                dst.write_all_at(b"end", 5 + data.len() as u64).unwrap();
                let n = if file {
                    codec.restore_file_segment(&src, &dst, 5, data.len())
                } else {
                    codec.restore_stream_segment(&wire[..], &dst, 5, data.len())
                }
                .unwrap();
                assert_eq!(n, data.len());
                out.clear();
                (&dst).read_to_end(&mut out).unwrap();
                assert_eq!(&out[..5], b"start");
                assert_eq!(&out[5..5 + n], data);
                assert_eq!(&out[5 + n..], b"end");
            }
        }
    }
}

#[test]
fn late_record_errors_preserve_output_prefix_and_allow_retry() {
    let codec = Codec::new(4).unwrap();
    let mut body = raw_record(b"first");
    body.extend(raw_record(b"second"));
    // A malformed structural span in the third job, followed by a valid job.
    body.push(69);
    for n in [1u32, 2, 0, 0] {
        body.extend(n.to_le_bytes());
    }
    body.extend([0, 0]);
    body.extend(raw_record(b"last"));
    let wire = wire_record(71, &body, 16, 0, 0);
    let mut out = Vec::new();
    assert!(codec.restore_stream(&wire[..], &mut out, 16).is_err());
    assert_eq!(out, b"firstsecond");
    #[cfg(unix)]
    {
        let mut src = tempfile::tempfile().unwrap();
        src.write_all(&wire).unwrap();
        assert!(codec
            .restore_file(&src, &tempfile::tempfile().unwrap(), 16)
            .is_err());
    }
    let wire = wire_record(71, &raw_record(b"ok").repeat(24), 48, 0, 0);
    let mut short = [0u8; 7];
    let err = codec
        .restore_stream(&wire[..], &mut short[..], 48)
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WriteZero);
    assert_eq!(&short, b"okokoko");
    check_all(&codec, &b"ok".repeat(24), &wire);
}

#[test]
#[cfg(unix)]
fn concurrent_disjoint_segments_share_a_codec_and_survive_retry() {
    use std::{sync::Barrier, thread};
    // Mix independent download parts on one pool. Give every part different
    // bytes so a late write to the wrong range cannot accidentally pass.
    let codec = Codec::with_stream_budget(4, MIN_BUFFER_BUDGET).unwrap();
    let mut apk = Vec::new();
    let mut parts = Vec::new();
    for (i, mode) in [0, 71, 72, 0, 71, 72].into_iter().enumerate() {
        let start = apk.len();
        let mut body = Vec::new();
        for j in 0..17 {
            let data = vec![(17 * i + j) as u8; if j % 4 == 1 { 140_000 } else { j + 3 }];
            apk.extend_from_slice(&data);
            let mut record = raw_record(&data);
            match mode {
                71 => body.append(&mut record),
                72 => {
                    body.extend_from_slice(&record[..9]);
                    body.extend_from_slice(&record[17..]);
                }
                _ => body.extend_from_slice(&wire_record(0, &data, data.len(), 0, 0)[16..]),
            }
        }
        let n = apk.len() - start;
        let wire = if mode == 0 {
            let mut header = b"ZZJZZH01".to_vec();
            header.extend((n as u64).to_le_bytes());
            header.extend(body);
            header
        } else {
            wire_record(mode, &body, n, 0, 0)
        };
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&wire).unwrap();
        parts.push((start as u64, n, wire, file));
    }
    let target = tempfile::tempfile().unwrap();
    target.set_len(apk.len() as u64).unwrap();
    let start = Barrier::new(parts.len());
    thread::scope(|scope| {
        for (i, (offset, n, wire, file)) in parts.iter().enumerate() {
            let (codec, target, start) = (&codec, &target, &start);
            scope.spawn(move || {
                start.wait();
                if i == 1 {
                    let truncated = &wire[..wire.len() - 1];
                    assert!(codec
                        .restore_stream_segment(truncated, target, *offset, *n)
                        .is_err());
                }
                let result = if i % 2 == 0 {
                    codec.restore_file_segment(file, target, *offset, *n)
                } else {
                    codec.restore_stream_segment(&wire[..], target, *offset, *n)
                };
                assert_eq!(result.unwrap(), *n);
            });
        }
    });
    let mut restored = Vec::new();
    (&target).read_to_end(&mut restored).unwrap();
    assert_eq!(restored, apk);
}

#[test]
fn malformed_inner_records_fail_before_allocating_oversized_buffers() {
    let codec = Codec::with_stream_budget(4, MIN_BUFFER_BUDGET).unwrap();
    let bad = |wire: &[u8]| {
        assert!(codec.restore_stream(wire, io::sink(), 128).is_err());
        assert!(codec.restore(wire, 128).is_err());
    };
    for body in [
        vec![255, 1, 0],
        vec![0, 0],
        vec![13, 4, 0],
        vec![0, 1, b'x', b'y'],
        vec![14, 1, 1, 0],
    ] {
        bad(&wire_record(69, &body, 1, 0, 0));
    }
    for (plain, corr) in [(0, 0), (1, 128), (usize::from(u16::MAX), 1), (13 << 20, 1)] {
        bad(&wire_record(70, &[0; 5], 1, plain, corr));
    }
    let record = |kind: u8, size: u32, plan: u32, plain: u32, corr: u32| {
        let mut data = vec![kind];
        for n in [size, plan, plain, corr] {
            data.extend(n.to_le_bytes());
        }
        data.push(0x1f);
        data
    };
    let raw = record(0, 1, 1, 0, 0);
    let wire = wire_record(71, &raw, 1, 0, 0);
    check_all(&codec, &[0x1f], &wire);
    bad(&wire_record(
        71,
        &[raw.clone(), raw.clone()].concat(),
        1,
        0,
        0,
    ));
    for body in [
        vec![0; 16],
        record(71, 1, 1, 0, 0),
        record(0, 0, 0, 0, 0),
        record(0, 2, 1, 0, 0),
        record(69, 1, u32::MAX, 0, 0),
        record(70, 1, 1, u32::MAX, 1),
        record(70, 1, 1, 4, 5),
    ] {
        bad(&wire_record(71, &body, 1, 0, 0));
    }
    let mut corrupt = wire.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    bad(&corrupt);
    let mut repeated = wire.clone();
    repeated.extend(&wire[41..]);
    repeated[33..41].copy_from_slice(&((wire.len() as u64 - 41) * 2).to_le_bytes());
    bad(&repeated);
    for n in 0..wire.len() {
        bad(&wire[..n]);
    }
}

#[test]
fn one_large_library_keeps_a_single_frame_in_both_zip_methods() {
    let mut lib = arm64(64000);
    lib.resize((12 << 20) + 123, 0);
    let payload = deflate(&lib, 1);
    let apk = zip_named(
        &[(0, &lib, lib.len() as u32), (8, &payload, lib.len() as u32)],
        &[b"lib/arm64-v8a/liba.so", b"lib/arm64-v8a/libb.so"],
    );
    let c = Codec::with_stream_budget(4, MIN_BUFFER_BUDGET).unwrap();
    let wire = o2(&c, &apk);
    let frames = packets(&wire);
    assert_eq!(frames.len(), 5);
    for (index, size) in [(1, lib.len()), (3, payload.len())] {
        assert_eq!(frames[index].1, size);
        assert!(matches!(frames[index].0, 68 | 71));
    }
    assert!(frames.iter().any(|p| p.0 == 71));
    let mut dst = Vec::new();
    c.restore_stream(wire.as_slice(), &mut dst, apk.len())
        .unwrap();
    assert_eq!(dst, apk);
}

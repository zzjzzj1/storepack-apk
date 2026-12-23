use apk_replay::{Codec, PackOptions};
use flate2::{write::DeflateEncoder, Compression};
use std::io::Write;

fn deflate(bytes: &[u8], level: u32) -> Vec<u8> {
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::new(level));
    enc.write_all(bytes).unwrap();
    enc.finish().unwrap()
}

#[path = "roundtrip/o2.rs"]
mod o2;
#[path = "roundtrip/o3.rs"]
mod o3;
#[cfg(unix)]
#[path = "roundtrip/o4.rs"]
mod o4;
#[path = "roundtrip/split.rs"]
mod split;

fn packets(wire: &[u8]) -> Vec<(u8, usize, &[u8])> {
    assert_eq!(&wire[..8], b"ZZJZZH01");
    let mut bytes = &wire[16..];
    let mut frames = Vec::new();
    while !bytes.is_empty() {
        let mode = bytes[0];
        let (header, size, length) = if matches!(mode, 68 | 71 | 72) {
            let header = if mode == 68 { 17 } else { 25 };
            (
                header,
                u64::from_le_bytes(bytes[1..9].try_into().unwrap()) as usize,
                u64::from_le_bytes(bytes[header - 8..header].try_into().unwrap()) as usize,
            )
        } else {
            (
                if mode == 70 { 21 } else { 13 },
                u32::from_le_bytes(bytes[1..5].try_into().unwrap()) as usize,
                u32::from_le_bytes(bytes[9..13].try_into().unwrap()) as usize,
            )
        };
        let (frame, tail) = bytes[header..].split_at(length);
        assert_eq!(
            zstd::zstd_safe::find_frame_compressed_size(frame).unwrap(),
            length
        );
        frames.push((mode, size, frame));
        bytes = tail;
    }
    frames
}

// ZIP fixture with descriptors, alignment bytes, duplicated names, an opaque
// signing-block-sized gap and a comment containing the EOCD signature.
fn zip(entries: &[(u16, &[u8], u32)]) -> Vec<u8> {
    zip_named(entries, &[])
}
fn zip_named(entries: &[(u16, &[u8], u32)], names: &[&[u8]]) -> Vec<u8> {
    let mut records = Vec::new();
    let mut out = Vec::new();
    for (index, &(method, bytes, expanded)) in entries.iter().enumerate() {
        let name = names.get(index).copied().unwrap_or(b"x");
        let off = out.len() as u32;
        let mut h = [0u8; 30];
        h[..4].copy_from_slice(b"PK\x03\x04");
        h[4] = 20;
        h[6] = 8;
        h[8..10].copy_from_slice(&method.to_le_bytes());
        h[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        h[28] = 4;
        out.extend(h);
        out.extend(name);
        out.extend(b"\xfe\xca\x00\x00");
        out.extend(bytes);
        out.extend(b"PK\x07\x08");
        out.extend(0u32.to_le_bytes());
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(expanded.to_le_bytes());
        let mut c = [0u8; 46];
        c[..4].copy_from_slice(b"PK\x01\x02");
        c[4] = 20;
        c[6] = 20;
        c[8] = 8;
        c[10..12].copy_from_slice(&method.to_le_bytes());
        c[20..24].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        c[24..28].copy_from_slice(&expanded.to_le_bytes());
        c[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
        c[42..46].copy_from_slice(&off.to_le_bytes());
        records.extend(c);
        records.extend(name);
    }
    out.extend([0x5b; 207]);
    let start = out.len() as u32;
    let size = records.len() as u32;
    out.extend(records);
    let mut e = [0u8; 22];
    e[..4].copy_from_slice(b"PK\x05\x06");
    e[8..10].copy_from_slice(&(entries.len() as u16).to_le_bytes());
    e[10..12].copy_from_slice(&(entries.len() as u16).to_le_bytes());
    e[12..16].copy_from_slice(&size.to_le_bytes());
    e[16..20].copy_from_slice(&start.to_le_bytes());
    e[20] = 4;
    out.extend(e);
    out.extend(b"PK\x05\x06");
    out
}

#[test]
fn restores_exact_bits_for_mixed_records() {
    let text = b"dynamic Huffman, repeated words and distances.".repeat(5300);
    let dynamic = deflate(&text, 8);
    assert_eq!((dynamic[0] >> 1) & 3, 2);
    // Final fixed empty block with six nonzero trailing bits.
    let empty = [3, 0xfc];
    // Non-final fixed empty block, followed by a stored block with 3 nonzero alignment bits.
    let stored = [2, 0xe4, 3, 0, 0xfc, 0xff, b'a', b'b', b'c'];
    // A fixed block with literal A, followed by code 284 + 31 and distance 1.
    let mut bits = vec![1, 1, 0];
    let mut put = |v: u32, n: u32| {
        for shift in 0..n {
            bits.push(((v >> shift) & 1) as u8);
        }
    };
    put(0x8e, 8); // fixed literal 65, canonical code 0x71, reversed
    put(0x23, 8); // code 284, canonical code 0xc4, reversed
    put(31, 5);
    put(0, 5);
    put(0, 7);
    let irregular: Vec<u8> = bits
        .chunks(8)
        .map(|b| b.iter().enumerate().map(|(i, v)| v << i).sum())
        .collect();
    let apk = zip(&[
        (8, &dynamic, text.len() as u32),
        (8, &empty, 0),
        (8, &stored, 3),
        (8, &irregular, 259),
        (0, b"already stored", 14),
        (8, &[0xff], 0),
    ]);
    let codec = Codec::new(2).unwrap();
    let (wire, stats) = codec.pack(&apk, 2).unwrap();
    assert_eq!(stats.deflate_entries, 5);
    // The server may choose a smaller direct frame for this tiny group.
    assert!(stats.transformed_entries <= 4);
    assert_eq!(codec.restore(&wire, apk.len()).unwrap(), apk);
    let (profiled, _) = codec.restore_profiled(&wire, apk.len()).unwrap();
    assert_eq!(profiled, apk);
}

#[test]
fn workers_agree_and_reject_corrupt_input() {
    let large = vec![0x83; 5 << 20];
    let z = deflate(b"hello world", 1);
    let apk = zip(&[(0, &large, large.len() as u32), (8, &z, 11), (0, b"x", 1)]);
    let one = Codec::new(1).unwrap();
    let many = Codec::new(4).unwrap();
    let (w, stats) = one.pack(&apk, 1).unwrap();
    assert!(stats.groups > 1);
    assert_eq!(w, many.pack(&apk, 1).unwrap().0);
    let mut dst = vec![0; apk.len()];
    many.restore_into(&w, &mut dst).unwrap();
    assert_eq!(dst, apk);
    assert!(many.restore(&w, apk.len() - 1).is_err());
    assert!(one.restore(&w[..w.len() - 1], apk.len()).is_err());
    let mut corrupt = w.clone();
    *corrupt.last_mut().unwrap() ^= 0x31;
    assert!(one.restore(&corrupt, apk.len()).is_err());
    let mut wrong_size = w;
    wrong_size[8..16].copy_from_slice(&((apk.len() - 1) as u64).to_le_bytes());
    assert!(one.restore(&wrong_size, apk.len()).is_err());
    assert!(one.pack(b"not a zip", 1).is_err());
}

fn zip64(method: u16, payload: &[u8], expanded: usize) -> Vec<u8> {
    let small = zip(&[(method, payload, expanded as u32)]);
    let end = small.len() - 26;
    let cd = u32::from_le_bytes(small[end + 16..end + 20].try_into().unwrap()) as usize;
    let mut out = small[..cd].to_vec();
    let mut central = small[cd..end].to_vec();
    central[20..28].fill(0xff);
    central[42..46].fill(0xff);
    central[30..32].copy_from_slice(&28u16.to_le_bytes());
    central.extend([1, 0, 24, 0]);
    central.extend((expanded as u64).to_le_bytes());
    central.extend((payload.len() as u64).to_le_bytes());
    central.extend(0u64.to_le_bytes());
    out.extend(&central);
    let zip64 = out.len();
    out.extend(b"PK\x06\x06");
    out.extend(44u64.to_le_bytes());
    out.extend([45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.extend(1u64.to_le_bytes());
    out.extend(1u64.to_le_bytes());
    out.extend((central.len() as u64).to_le_bytes());
    out.extend((cd as u64).to_le_bytes());
    out.extend(b"PK\x06\x07");
    out.extend(0u32.to_le_bytes());
    out.extend((zip64 as u64).to_le_bytes());
    out.extend(1u32.to_le_bytes());
    let mut e = small[end..].to_vec();
    e[8..20].fill(0xff);
    out.extend(e);
    out
}

#[test]
fn stream_and_zip64_directory_roundtrip() {
    let bytes = b"zip64 extended sizes and offsets";
    let out = zip64(8, &deflate(bytes, 1), bytes.len());
    let c = Codec::new(3).unwrap();
    let (wire, stats) = c.pack(&out, 1).unwrap();
    assert_eq!(stats.deflate_entries, 1);
    let mut dst = Vec::new();
    assert_eq!(
        c.restore_stream(&wire[..], &mut dst, out.len()).unwrap(),
        out.len()
    );
    assert_eq!(dst, out);
    let mut trailing = wire.clone();
    trailing.push(0);
    assert!(c
        .restore_stream(&trailing[..], std::io::sink(), out.len())
        .is_err());
    assert!(c
        .restore_stream(&wire[..wire.len() - 1], std::io::sink(), out.len())
        .is_err());
    assert!(c
        .restore_stream(&wire[..], std::io::sink(), out.len() - 1)
        .is_err());
}

#[test]
fn cli_rejects_damaged_frames_and_preserves_existing_files() {
    use std::{fs, process::Command};
    let dir = tempfile::tempdir().unwrap();
    let wire_file = dir.path().join("sample.apkr");
    let out = dir.path().join("result.apk");
    let apk = zip(&[(0, b"sample bytes", 12)]);
    let (mut wire, _) = Codec::new(1).unwrap().pack(&apk, 1).unwrap();
    *wire.last_mut().unwrap() ^= 1; // Damage the Zstd frame checksum.
    fs::write(&wire_file, &wire).unwrap();
    let restore = || {
        Command::new(env!("CARGO_BIN_EXE_storepack-apk"))
            .arg("restore")
            .arg(&wire_file)
            .arg(&out)
            .args(["--threads", "1"])
            .output()
            .unwrap()
    };
    assert!(!restore().status.success());
    assert!(!out.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    *wire.last_mut().unwrap() ^= 1;
    fs::write(&wire_file, wire).unwrap();
    fs::write(&out, b"existing file").unwrap();
    assert!(!restore().status.success());
    assert_eq!(fs::read(&out).unwrap(), b"existing file");
}

#[test]
fn rejects_unknown_magic_before_writing_or_trusting_the_size() {
    use std::io::{Cursor, ErrorKind};
    let apk = zip(&[(8, &[3, 0xfc], 0), (0, b"test", 4)]);
    let codec = Codec::new(3).unwrap();
    let (wire, _) = codec.pack(&apk, 1).unwrap();
    assert_eq!(&wire[..8], b"ZZJZZH01");
    assert_eq!(&wire[8..16], &(apk.len() as u64).to_le_bytes());
    let reject = |bad: &[u8]| {
        let mut dst = vec![0x7f; apk.len()];
        assert_eq!(
            codec.restore(bad, apk.len()).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert!(codec.restore_profiled(bad, apk.len()).is_err());
        assert!(codec.restore_into(bad, &mut dst).is_err());
        assert!(dst.iter().all(|&b| b == 0x7f));
        let mut input = Cursor::new(bad);
        let mut out = Vec::new();
        assert!(codec
            .restore_stream(&mut input, &mut out, apk.len())
            .is_err());
        assert_eq!(input.position(), 8);
        assert!(out.is_empty());
        #[cfg(unix)]
        {
            let mut src = tempfile::tempfile().unwrap();
            src.write_all(bad).unwrap();
            let dst = tempfile::tempfile().unwrap();
            assert!(codec.restore_file(&src, &dst, apk.len()).is_err());
            assert_eq!(dst.metadata().unwrap().len(), 0);
        }
    };
    for magic in [b"BADMAGIC", b"zzjzzh01", b"ZZJZZH00", b"ZZJZZH02", &[0; 8]] {
        let mut bad = wire.clone();
        bad[..8].copy_from_slice(magic);
        reject(&bad);
    }
    for i in 0..8 {
        let mut bad = wire.clone();
        bad[i] ^= 1;
        reject(&bad);
    }
}

#[test]
fn stored_threshold_changes_the_frame_mode_only() {
    let codec = Codec::new(4).unwrap();
    for n in [8 << 20, (8 << 20) + 1] {
        let apk = zip64(0, &vec![0x4b; n], n);
        let (wire, _) = codec.pack(&apk, 1).unwrap();
        assert_eq!(&wire[..8], b"ZZJZZH01");
        assert_eq!(&wire[8..16], &(apk.len() as u64).to_le_bytes());
        assert_eq!(packets(&wire).iter().any(|p| p.0 == 68), n > 8 << 20);
        let mut out = Vec::new();
        codec
            .restore_stream(wire.as_slice(), &mut out, apk.len())
            .unwrap();
        assert_eq!(out, apk);
        #[cfg(unix)]
        {
            use std::io::Read;
            let mut src = tempfile::tempfile().unwrap();
            src.write_all(&wire).unwrap();
            let mut dst = tempfile::tempfile().unwrap();
            codec.restore_file(&src, &dst, apk.len()).unwrap();
            out.clear();
            dst.read_to_end(&mut out).unwrap();
            assert_eq!(out, apk);
        }
    }
}

#[test]
fn forward_packets_support_fragmented_input_and_parallel_groups() {
    use std::io::{self, Read};
    struct ShortReads<'a>(&'a [u8]);
    impl Read for ShortReads<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(3);
            self.0.read(&mut buf[..n])
        }
    }
    let a = b"first group has distinct literals and matches".repeat(800);
    let b = b"the end of the APK uses another tree".repeat(600);
    let a_stream = deflate(&a, 7);
    let b_stream = deflate(&b, 9);
    let stored = vec![0xa7; (9 << 20) + 23];
    let apk = zip(&[
        (8, &a_stream, a.len() as u32),
        (0, &stored, stored.len() as u32),
        (8, &b_stream, b.len() as u32),
    ]);
    let one = Codec::new(1).unwrap();
    let many = Codec::new(4).unwrap();
    let (wire, s) = many.pack(&apk, 2).unwrap();
    assert_eq!(&wire[..8], b"ZZJZZH01");
    assert!(s.groups > 2);
    let frames = packets(&wire);
    assert_eq!(frames.len(), s.groups);
    assert_eq!(frames.iter().filter(|f| f.0 == 68).count(), 1);
    assert_eq!(one.pack(&apk, 2).unwrap().0, wire);
    for codec in [&one, &many] {
        let mut out = Vec::new();
        codec
            .restore_stream(ShortReads(&wire), &mut out, apk.len())
            .unwrap();
        assert_eq!(out, apk);
    }
    let mut oversized = wire.clone();
    oversized[17..21].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut corrupt = wire.clone();
    *corrupt.last_mut().unwrap() ^= 0x55;
    let mut extra_frame = wire;
    extra_frame.extend(zstd::bulk::compress(b"extra", 1).unwrap());
    for bad in [oversized, corrupt, extra_frame] {
        assert!(many.restore(&bad, apk.len()).is_err());
        assert!(many
            .restore_stream(ShortReads(&bad), io::sink(), apk.len())
            .is_err());
    }
}

#[test]
fn writes_first_packet_before_reading_the_next_one() {
    use std::{
        cell::Cell,
        io::{self, Read},
    };
    struct Input<'a> {
        wire: &'a [u8],
        at: usize,
        gate: usize,
        wrote: &'a Cell<bool>,
    }
    impl Read for Input<'_> {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            if self.at >= self.gate && !self.wrote.get() {
                return Err(io::Error::other("read ahead of first output"));
            }
            let end = if self.wrote.get() {
                self.wire.len()
            } else {
                self.gate
            };
            let n = dst.len().min(end - self.at).min(4093);
            dst[..n].copy_from_slice(&self.wire[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }
    struct Sink<'a>(&'a Cell<bool>, Vec<u8>);
    impl Write for Sink<'_> {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            let n = b.len().min(1777);
            self.0.set(true);
            self.1.extend_from_slice(&b[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let bytes = vec![0xab; 10 << 20];
    let apk = zip(&[(0, &bytes, bytes.len() as u32)]);
    let c = Codec::new(4).unwrap();
    let (w, s) = c.pack(&apk, 1).unwrap();
    assert!(s.groups >= 2);
    let gate = 16 + 13 + u32::from_le_bytes(w[25..29].try_into().unwrap()) as usize;
    assert!(gate < w.len());
    let wrote = Cell::new(false);
    let input = Input {
        wire: &w,
        at: 0,
        gate,
        wrote: &wrote,
    };
    let mut sink = Sink(&wrote, Vec::new());
    assert_eq!(
        c.restore_stream(input, &mut sink, apk.len()).unwrap(),
        apk.len()
    );
    assert_eq!(sink.1, apk);
}

#[test]
fn stream_at_minimum_budget_and_writer_errors_return() {
    use std::io;
    let data = b"packet data".repeat(39);
    let mut compressor = zstd::bulk::Compressor::new(1).unwrap();
    compressor.include_checksum(true).unwrap();
    let frame = compressor.compress(&data).unwrap();
    let mut wire = Vec::from(*b"ZZJZZH01");
    wire.extend_from_slice(&(data.len() as u64 * 20).to_le_bytes());
    for _ in 0..20 {
        wire.push(0);
        for size in [data.len(), data.len(), frame.len()] {
            wire.extend_from_slice(&(size as u32).to_le_bytes());
        }
        wire.extend_from_slice(&frame);
    }
    assert!(Codec::with_stream_budget(4, (25 << 20) - 1).is_err());
    let mut out = Vec::new();
    let exact = Codec::with_stream_budget(4, 25 << 20).unwrap();
    exact
        .restore_stream(wire.as_slice(), &mut out, usize::MAX)
        .unwrap();
    assert_eq!(out, data.repeat(20));

    struct BreakAfterOne(bool);
    impl Write for BreakAfterOne {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if self.0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.0 = true;
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let c = Codec::new(4).unwrap();
    let err = c
        .restore_stream(wire.as_slice(), BreakAfterOne(false), usize::MAX)
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    assert!(Codec::with_stream_budget(1, 0).is_err());
}

#[test]
fn stored_frames_match_direct_zstd_at_exact_entry_boundaries() {
    const CHUNK: usize = 32 << 20;
    let mut data = vec![0x33; CHUNK + 17];
    data[CHUNK - 1..].fill(0x99);
    let apk = zip64(0, &data, data.len());
    let codec = Codec::new(4).unwrap();
    let mut direct = zstd::bulk::Compressor::new(1).unwrap();
    direct.include_checksum(true).unwrap();
    for chunk_stored in [false, true] {
        let (wire, stats) = codec
            .pack_with_options(
                &apk,
                PackOptions {
                    level: 1,
                    chunk_stored,
                },
            )
            .unwrap();
        assert_eq!(stats.deflate_entries, 0);
        let frames = packets(&wire);
        let wide: Vec<_> = frames.iter().filter(|f| f.0 == 68).collect();
        let chunks = data.chunks(if chunk_stored { CHUNK } else { data.len() });
        assert_eq!(wide.len(), chunks.len());
        for ((_, n, frame), raw) in wide.into_iter().zip(chunks) {
            assert_eq!(*n, raw.len());
            assert_eq!(*frame, direct.compress(raw).unwrap());
        }
        let mut restored = Vec::new();
        codec
            .restore_stream(&wire[..], &mut restored, apk.len())
            .unwrap();
        assert_eq!(restored, apk);
        restored.clear();
        assert_eq!(codec.restore(&wire, apk.len()).unwrap(), apk);
        assert_eq!(codec.restore_profiled(&wire, apk.len()).unwrap().0, apk);
        #[cfg(unix)]
        {
            use std::io::{Read, Seek, SeekFrom};
            let mut src = tempfile::tempfile().unwrap();
            src.write_all(&wire).unwrap();
            let mut dst = tempfile::tempfile().unwrap();
            codec.restore_file(&src, &dst, apk.len()).unwrap();
            assert_eq!(src.stream_position().unwrap(), wire.len() as u64);
            assert_eq!(dst.stream_position().unwrap(), 0);
            dst.read_to_end(&mut restored).unwrap();
            assert_eq!(restored, apk);
            assert!(codec.restore_file(&src, &dst, apk.len()).is_err());
            dst.set_len(0).unwrap();
            src.seek(SeekFrom::End(-1)).unwrap();
            src.write_all(&[wire[wire.len() - 1] ^ 1]).unwrap();
            assert!(codec.restore_file(&src, &dst, apk.len()).is_err());
        }
    }
}

#[test]
fn wide_frame_streams_before_eof_and_checks_its_exact_extent() {
    use std::{
        cell::Cell,
        io::{self, Read},
    };
    let mut state = 0x783f1132u32;
    let data: Vec<_> = (0..(1 << 20))
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    let mut z = zstd::bulk::Compressor::new(1).unwrap();
    z.include_checksum(true).unwrap();
    let frame = z.compress(&data).unwrap();
    let mut wire = b"ZZJZZH01".to_vec();
    wire.extend((data.len() as u64).to_le_bytes());
    wire.push(68);
    wire.extend((data.len() as u64).to_le_bytes());
    wire.extend((frame.len() as u64).to_le_bytes());
    wire.extend(&frame);

    struct Input<'a> {
        bytes: &'a [u8],
        consumed: usize,
        wrote: &'a Cell<bool>,
    }
    impl Read for Input<'_> {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            if self.consumed >= 512 << 10 && !self.wrote.get() {
                return Err(io::Error::other("waited for the entire STORED frame"));
            }
            let n = dst.len().min(4096);
            let count = self.bytes.read(&mut dst[..n])?;
            self.consumed += count;
            Ok(count)
        }
    }
    struct Output<'a>(&'a Cell<bool>, Vec<u8>);
    impl Write for Output<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.set(true);
            self.1.write(&bytes[..bytes.len().min(4093)])
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let codec = Codec::with_stream_budget(4, 25 << 20).unwrap();
    let wrote = Cell::new(false);
    let mut output = Output(&wrote, Vec::new());
    codec
        .restore_stream(
            Input {
                bytes: &wire,
                consumed: 0,
                wrote: &wrote,
            },
            &mut output,
            data.len(),
        )
        .unwrap();
    assert_eq!(output.1, data);
    assert!(Codec::with_stream_budget(1, 24 << 20).is_err());
    let mut extra = wire.clone();
    extra.extend_from_slice(&frame[..1]);
    extra[25..33].copy_from_slice(&((frame.len() + 1) as u64).to_le_bytes());
    let mut truncated = wire.clone();
    truncated.pop();
    truncated[25..33].copy_from_slice(&((frame.len() - 1) as u64).to_le_bytes());
    let mut wrong_magic = wire.clone();
    wrong_magic[..8].copy_from_slice(b"BADMAGIC");
    let mut huge = wire.clone();
    huge[17..25].copy_from_slice(&u64::MAX.to_le_bytes());
    let mut damaged = wire;
    *damaged.last_mut().unwrap() ^= 1;
    for bad in [extra, truncated, wrong_magic, huge, damaged] {
        assert!(codec
            .restore_stream(&bad[..], io::sink(), data.len())
            .is_err());
        assert!(codec.restore(&bad, data.len()).is_err());
    }
}

use apk_replay::Codec;
use flate2::{write::DeflateEncoder, Compression};
use std::io::Write;

fn deflate(bytes: &[u8], level: u32) -> Vec<u8> {
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::new(level));
    enc.write_all(bytes).unwrap();
    enc.finish().unwrap()
}

// ZIP fixture with descriptors, alignment bytes, duplicated names, an opaque
// signing-block-sized gap and a comment containing the EOCD signature.
fn zip(entries: &[(u16, &[u8], u32)]) -> Vec<u8> {
    let mut records = Vec::new();
    let mut out = Vec::new();
    for &(method, bytes, expanded) in entries {
        let off = out.len() as u32;
        let mut h = [0u8; 30];
        h[..4].copy_from_slice(b"PK\x03\x04");
        h[4] = 20;
        h[6] = 8;
        h[8..10].copy_from_slice(&method.to_le_bytes());
        h[26] = 1;
        h[28] = 4;
        out.extend(h);
        out.extend(b"x\xfe\xca\x00\x00");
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
        c[28] = 1;
        c[42..46].copy_from_slice(&off.to_le_bytes());
        records.extend(c);
        records.push(b'x');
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

#[test]
fn stream_and_zip64_directory_roundtrip() {
    let bytes = b"zip64 extended sizes and offsets";
    let compressed = deflate(bytes, 1);
    let small = zip(&[(8, &compressed, bytes.len() as u32)]);
    let end = small.len() - 26;
    let cd = u32::from_le_bytes(small[end + 16..end + 20].try_into().unwrap()) as usize;
    let mut out = small[..cd].to_vec();
    let mut central = small[cd..end].to_vec();
    central[20..28].fill(0xff);
    central[42..46].fill(0xff);
    central[30..32].copy_from_slice(&28u16.to_le_bytes());
    central.extend([1, 0, 24, 0]);
    central.extend((bytes.len() as u64).to_le_bytes());
    central.extend((compressed.len() as u64).to_le_bytes());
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
fn reads_older_archives_and_skips_their_digest_field() {
    let apk = zip(&[(8, &[3, 0xfc], 0), (0, b"v1", 2)]);
    let codec = Codec::new(3).unwrap();
    for fixture in [
        include_bytes!("fixtures/legacy-v1.apkr").as_slice(),
        include_bytes!("fixtures/legacy-v2.apkr").as_slice(),
    ] {
        assert_eq!(codec.restore(fixture, apk.len()).unwrap(), apk);
        let mut wire = fixture.to_vec();
        wire[16..48].fill(0);
        assert_eq!(codec.restore(&wire, apk.len()).unwrap(), apk);
        let mut dst = vec![0; apk.len()];
        codec.restore_into(&wire, &mut dst).unwrap();
        assert_eq!(dst, apk);
        assert_eq!(codec.restore_profiled(&wire, apk.len()).unwrap().0, apk);
        dst.clear();
        codec
            .restore_stream(&wire[..], &mut dst, apk.len())
            .unwrap();
        assert_eq!(dst, apk);
    }
    // V3 removed exactly the digest field from a V2 global frame.
    let mut v3 = include_bytes!("fixtures/legacy-v2.apkr").to_vec();
    v3[..8].copy_from_slice(b"APKRPL03");
    v3.drain(16..48);
    assert_eq!(codec.restore(&v3, apk.len()).unwrap(), apk);
    let mut out = Vec::new();
    codec.restore_stream(&v3[..], &mut out, apk.len()).unwrap();
    assert_eq!(out, apk);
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
    assert_eq!(&wire[..8], b"APKRPL04");
    assert!(s.groups > 2);
    let mut packets = &wire[16..];
    let mut count = 0;
    while !packets.is_empty() {
        let len = u32::from_le_bytes(packets[9..13].try_into().unwrap()) as usize;
        assert_eq!(
            zstd::zstd_safe::find_frame_compressed_size(&packets[13..]).unwrap(),
            len
        );
        packets = &packets[13 + len..];
        count += 1;
    }
    assert_eq!(count, s.groups);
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
fn stream_budget_checked_before_frame_read_and_writer_errors_return() {
    use std::io::{self, Cursor};
    let data = b"packet data".repeat(39);
    let mut compressor = zstd::bulk::Compressor::new(1).unwrap();
    compressor.include_checksum(true).unwrap();
    let frame = compressor.compress(&data).unwrap();
    let mut wire = Vec::from(*b"APKRPL04");
    wire.extend_from_slice(&(data.len() as u64 * 20).to_le_bytes());
    for _ in 0..20 {
        wire.push(0);
        for size in [data.len(), data.len(), frame.len()] {
            wire.extend_from_slice(&(size as u32).to_le_bytes());
        }
        wire.extend_from_slice(&frame);
    }
    let needed = frame.len() + data.len();
    let too_small = Codec::with_stream_budget(4, needed - 1).unwrap();
    let mut input = Cursor::new(&wire);
    let mut out = Vec::new();
    assert!(too_small
        .restore_stream(&mut input, &mut out, usize::MAX)
        .is_err());
    assert_eq!(input.position(), 29);
    assert!(out.is_empty());
    let exact = Codec::with_stream_budget(4, needed).unwrap();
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

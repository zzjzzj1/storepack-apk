//! Parse grouped frames independently of the production header reader. This
//! also checks the on-wire boundaries used for ranged downloads and retries.
use super::o2::{arm64, check_all, dex};
use super::{deflate, packets, zip, zip_named};
use apk_replay::{plan_split, plan_split_auto, Codec, O3Options, Optimization, PackOptions};
use std::io::{self, Cursor, Read, Write};

const MIB: usize = 1 << 20;

fn o3(c: &Codec, apk: &[u8], frame_bytes: Option<usize>) -> Vec<u8> {
    let (wire, stats) = c
        .pack_o3(
            apk,
            O3Options {
                level: 3,
                frame_bytes,
            },
        )
        .unwrap();
    let frames = packets(&wire);
    assert_eq!(stats.groups, frames.len());
    let mut plan_bytes = 0;
    for (mode, size, frame) in frames {
        assert_eq!(mode, 72);
        assert_ne!(frame[4] & 4, 0);
        let plan = zstd::stream::decode_all(frame).unwrap();
        plan_bytes += plan.len();
        assert_eq!(
            zstd::zstd_safe::get_frame_content_size(frame).unwrap(),
            Some(plan.len() as u64)
        );
        let mut total = 0;
        let mut data = plan.as_slice();
        while !data.is_empty() {
            let opcode = data[0];
            assert!(matches!(opcode, 0..=67 | 69 | 70));
            let out = u32::from_le_bytes(data[1..5].try_into().unwrap()) as usize;
            let body = u32::from_le_bytes(data[5..9].try_into().unwrap()) as usize;
            assert!((1..=12 * MIB).contains(&out) && (1..=16 * MIB).contains(&body));
            let header = if opcode == 70 { 17 } else { 9 };
            data = &data[header + body..];
            total += out;
        }
        assert_eq!(size, total);
    }
    assert_eq!(stats.plan_bytes, plan_bytes);
    wire
}

#[test]
fn structured_and_column_plans_inside_one_zstd_stream() {
    let d = dex(8000, 0);
    let a = arm64(65_000);
    let zd = deflate(&d, 6);
    let za = deflate(&a, 6);
    let text = b"independent columns".repeat(21_000);
    let raw = deflate(&text, 6);
    let apk = zip_named(
        &[
            (0, &d, d.len() as u32),
            (0, &a, a.len() as u32),
            (8, &zd, d.len() as u32),
            (8, &za, a.len() as u32),
            (8, &raw, text.len() as u32),
        ],
        &[
            b"classes.dex",
            b"lib/a.so",
            b"classes2.dex",
            b"lib/b.so",
            b"res/raw/t",
        ],
    );
    let c = Codec::new(4).unwrap();
    assert_eq!(O3Options::default().level, 22);
    assert_eq!(O3Options::default().frame_bytes, Some(128 * MIB));
    let wire = o3(&c, &apk, None);
    assert_eq!(packets(&wire).len(), 1);
    let opts = PackOptions {
        level: 3,
        ..PackOptions::default()
    };
    let (other, stats) = Codec::new(1)
        .unwrap()
        .pack_with_optimization(&apk, opts, Optimization::O3)
        .unwrap();
    assert_eq!(wire, other);
    assert_eq!(stats.structured_entries, 4);
    assert_eq!(stats.structured_stored_entries, 2);
    check_all(&c, &apk, &wire);
    assert!(plan_split(&mut Cursor::new(&wire), 2).is_err());
    assert!(c.restore(&wire, apk.len() - 1).is_err());
    assert!(c
        .pack_o3(
            &apk,
            O3Options {
                frame_bytes: Some(0),
                ..O3Options::default()
            }
        )
        .is_err());
}

#[test]
fn independent_restarts_cross_large_entries_and_retry_at_an_offset() {
    let d = dex(2048, 13 * MIB);
    let stored = vec![67; 9 * MIB];
    let apk = zip_named(
        &[(0, &d, d.len() as u32), (0, &stored, stored.len() as u32)],
        &[b"classes.dex", b"assets/file.bin"],
    );
    let c = Codec::new(4).unwrap();
    let wire = o3(&c, &apk, Some(5 * MIB));
    let mut input = Cursor::new(&wire);
    let parts = plan_split_auto(&mut input).unwrap();
    assert_eq!(parts.len(), apk.len().div_ceil(5 * MIB));
    assert_eq!(parts, plan_split(&mut input, parts.len()).unwrap());
    assert!(parts.iter().all(|p| p.frame_count == 1));
    assert!(parts[1].apk_offset < d.len() as u64);
    let merged = plan_split(&mut input, 2).unwrap();
    assert_eq!(
        merged.iter().map(|p| p.frame_count).sum::<usize>(),
        parts.len()
    );
    check_all(&c, &apk, &wire);
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        let out = tempfile::tempfile().unwrap();
        let start = (1u64 << 31) + 37;
        out.set_len(start + apk.len() as u64 + 1).unwrap();
        out.write_all_at(b"X", start - 1).unwrap();
        out.write_all_at(b"Y", start + apk.len() as u64).unwrap();
        for (i, p) in parts.iter().enumerate().rev() {
            let mut part = Vec::new();
            p.write_to(&mut input, &mut part).unwrap();
            assert_eq!(
                &part[16..],
                &wire[p.source_offset as usize..][..p.source_length as usize]
            );
            let offset = start + p.apk_offset;
            let n = p.apk_length as usize;
            if i == 1 {
                assert!(c
                    .restore_stream_segment(&part[..part.len() - 1], &out, offset, n)
                    .is_err());
                assert_eq!(
                    c.restore_stream_segment(&part[..], &out, offset, n)
                        .unwrap(),
                    n
                );
            } else {
                let mut src = tempfile::tempfile().unwrap();
                src.write_all(&part).unwrap();
                assert_eq!(c.restore_file_segment(&src, &out, offset, n).unwrap(), n);
            }
        }
        let mut actual = vec![0; apk.len() + 2];
        out.read_exact_at(&mut actual, start - 1).unwrap();
        assert_eq!(actual[0], b'X');
        assert_eq!(actual[apk.len() + 1], b'Y');
        assert_eq!(&actual[1..=apk.len()], apk);
    }
}

fn record(mode: u8, n: usize, body: &[u8]) -> Vec<u8> {
    let mut v = vec![mode];
    v.extend((n as u32).to_le_bytes());
    v.extend((body.len() as u32).to_le_bytes());
    v.extend(body);
    v
}

fn group(n: usize, body: &[u8], log: u32) -> Vec<u8> {
    let mut z = zstd::bulk::Compressor::new(1).unwrap();
    z.include_checksum(true).unwrap();
    z.window_log(log).unwrap();
    let frame = z.compress(body).unwrap();
    let mut wire = b"ZZJZZH01".to_vec();
    wire.extend((n as u64).to_le_bytes());
    wire.push(72);
    for k in [n, body.len(), frame.len()] {
        wire.extend((k as u64).to_le_bytes());
    }
    wire.extend(frame);
    wire
}

#[test]
fn fragmented_reads_deliver_before_frame_end_and_propagate_io_errors() {
    use std::cell::Cell;
    let data = dex(128, 2 * MIB);
    let plan = data
        .chunks(32 << 10)
        .flat_map(|p| record(0, p.len(), p))
        .collect::<Vec<_>>();
    let wire = group(data.len(), &plan, 25);
    let read = Cell::new(0usize);
    struct Input<'a>(&'a [u8], &'a Cell<usize>);
    impl Read for Input<'_> {
        fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
            let len = p.len().min(127);
            let n = self.0.read(&mut p[..len])?;
            self.1.set(self.1.get() + n);
            Ok(n)
        }
    }
    struct Sink<F>(F);
    impl<F: FnMut(&[u8]) -> io::Result<usize>> Write for Sink<F> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            (self.0)(data)
        }
        fn flush(&mut self) -> io::Result<()> {
            panic!("must not flush a borrowed writer")
        }
    }
    for workers in [1, 4] {
        let c = Codec::new(workers).unwrap();
        read.set(0);
        let mut pos = 0;
        let sink = Sink(|buf: &[u8]| {
            if pos == 0 {
                assert!(read.get() < wire.len());
            }
            assert_eq!(buf, &data[pos..pos + buf.len()]);
            pos += buf.len();
            Ok(buf.len())
        });
        assert_eq!(
            c.restore_stream(Input(&wire, &read), sink, data.len())
                .unwrap(),
            data.len()
        );
        assert_eq!(pos, data.len());
        let mut writes = 0;
        let broken = Sink(|buf: &[u8]| {
            writes += 1;
            if writes == 3 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(buf.len())
        });
        assert_eq!(
            c.restore_stream(&wire[..], broken, data.len())
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(c.restore(&wire, data.len()).unwrap(), data);
    }
}

#[test]
fn reject_bad_headers_nested_records_truncation_and_extra_payload() {
    let c = Codec::new(3).unwrap();
    let bad = |wire: &[u8]| {
        assert!(c.restore(wire, 1024).is_err());
        assert!(c.restore_stream(wire, io::sink(), 1024).is_err());
        #[cfg(unix)]
        {
            let mut source = tempfile::tempfile().unwrap();
            source.write_all(wire).unwrap();
            assert!(c
                .restore_file(&source, &tempfile::tempfile().unwrap(), 1024)
                .is_err());
        }
    };
    let record1 = record(0, 1, b"X");
    let wire = group(1, &record1, 25);
    assert_eq!(c.restore(&wire, 1).unwrap(), b"X");
    for n in 0..wire.len() {
        bad(&wire[..n]);
    }
    for mode in [4, 63, 68, 70, 71, 72, 255] {
        bad(&group(1, &record(mode, 1, b"X"), 25));
    }
    for body in [
        vec![0],
        record(0, 0, b""),
        record(0, 1, b""),
        record(0, 2, b"A"),
        [record1.clone(), record1.clone()].concat(),
    ] {
        bad(&group(1, &body, 25));
    }
    let mut huge = record1.clone();
    huge[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
    bad(&group(1, &huge, 25));
    let mut corrupt = wire.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    bad(&corrupt);
    let mut repeated = wire.clone();
    repeated.extend(&wire[41..]);
    repeated[33..41].copy_from_slice(&((wire.len() as u64 - 41) * 2).to_le_bytes());
    bad(&repeated);
    let mut longer = wire.clone();
    longer[25..33].copy_from_slice(&(record1.len() as u64 + 1).to_le_bytes());
    bad(&longer);
    assert!(plan_split_auto(&mut Cursor::new(longer)).is_err());
    let ordinary = c.pack(&zip(&[(0, b"", 0)]), 1).unwrap().0;
    for (a, b) in [(&ordinary, &wire), (&wire, &ordinary)] {
        let mut mixed = a.clone();
        mixed.extend_from_slice(&b[16..]);
        let size = u64::from_le_bytes(ordinary[8..16].try_into().unwrap()) + 1;
        mixed[8..16].copy_from_slice(&size.to_le_bytes());
        bad(&mixed);
        assert!(plan_split_auto(&mut Cursor::new(mixed)).is_err());
    }
}

#[test]
fn fixed_budget_counts_the_actual_window_and_one_record() {
    let body = record(0, 4 * MIB, &vec![0; 4 * MIB]).repeat(9);
    let n = 36 * MIB;
    let small = Codec::with_stream_budget(4, 25 * MIB).unwrap();
    let wire = group(n, &body, 25);
    assert!(small.restore_stream(&wire[..], io::sink(), n).is_err());
    assert!(small.restore(&wire, n).is_err());
    let tight = Codec::with_stream_budget(4, 37 * MIB).unwrap();
    assert_eq!(tight.restore_stream(&wire[..], io::sink(), n).unwrap(), n);
    #[cfg(unix)]
    {
        let mut src = tempfile::tempfile().unwrap();
        src.write_all(&wire).unwrap();
        assert!(small
            .restore_file(&src, &tempfile::tempfile().unwrap(), n)
            .is_err());
        assert_eq!(
            tight
                .restore_file(&src, &tempfile::tempfile().unwrap(), n)
                .unwrap(),
            n
        );
    }
    let narrow = group(n, &body, 23);
    assert_eq!(small.restore_stream(&narrow[..], io::sink(), n).unwrap(), n);
    let oversized = group(n, &body, 26);
    assert!(plan_split_auto(&mut Cursor::new(&oversized)).is_err());
    assert!(Codec::new(4)
        .unwrap()
        .restore_stream(&oversized[..], io::sink(), n)
        .is_err());
}

#[test]
fn cli_framing_is_explicit_and_preserves_existing_paths() {
    use std::{fs, process::Command};
    let tmp = tempfile::tempdir().unwrap();
    let apk = tmp.path().join("app.apk");
    let wire = tmp.path().join("app.apkr");
    let data = zip(&[(0, b"test", 4)]);
    fs::write(&apk, &data).unwrap();
    let pack = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_storepack-apk"))
            .arg("pack")
            .arg(&apk)
            .arg(&wire)
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    };
    for args in [
        &["--frame-mib", "4"][..],
        &["-O2", "--single-frame"],
        &["-O2", "-O3"],
        &["-O3", "--frame-mib", "0"],
        &["-O3", "--frame-mib", "18446744073709551615"],
        &["-O3", "--chunk-stored", "false"],
        &["-O3", "--frame-mib", "1", "--single-frame"],
        &["-O3", "--single-frame", "--frame-mib", "1"],
        &["-O3", "--level", "23"],
    ] {
        assert!(!pack(args), "{args:?}");
        assert!(!wire.exists());
    }
    assert!(pack(&["--single-frame", "-O3", "--level", "3"]));
    let saved = fs::read(&wire).unwrap();
    assert_eq!(saved[16], 72);
    assert!(!pack(&["-O3"]));
    assert_eq!(saved, fs::read(&wire).unwrap());
    assert_eq!(
        Codec::new(1).unwrap().restore(&saved, data.len()).unwrap(),
        data
    );
}

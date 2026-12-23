use super::{
    deflate,
    o2::{arm64, dex},
    zip_named,
};
use apk_replay::{Codec, O4Index, O4Layout, O4Options, O4_BUFFER_BUDGET};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::FileExt,
    sync::OnceLock,
};

struct Fixture {
    apk: Vec<u8>,
    plain: Vec<u8>,
    reordered: Vec<u8>,
    auto: Vec<u8>,
}
fn fixture() -> &'static Fixture {
    static ALL: OnceLock<Fixture> = OnceLock::new();
    ALL.get_or_init(|| {
        let code = dex(3300, 128);
        let so = arm64(45000);
        let packed = deflate(&code, 6);
        let def_so = deflate(&so, 6);
        let a = (0, code.as_slice(), code.len() as u32);
        let b = (0, so.as_slice(), so.len() as u32);
        let raw = (0, &[7; 65536][..], 65536);
        let apk = zip_named(
            &[
                a,
                b,
                a,
                raw,
                b,
                a,
                b,
                (8, &packed, code.len() as u32),
                (8, &def_so, so.len() as u32),
            ],
            &[
                b"classes.dex",
                b"lib/arm64-v8a/a.so",
                b"classes2.dex",
                b"res",
                b"lib/b.so",
                b"classes3.dex",
                b"lib/c.so",
                b"classes4.dex",
                b"lib/d.so",
            ],
        );
        let c = Codec::for_packing(3).unwrap();
        let pack = |layout| {
            c.pack_o4(
                &apk,
                O4Options {
                    quality: 4,
                    group_bytes: 90 << 10,
                    layout,
                },
            )
            .unwrap()
            .0
        };
        let (plain, reordered, auto) = (
            pack(O4Layout::Original),
            pack(O4Layout::Reordered),
            pack(O4Layout::Auto),
        );
        Fixture {
            apk,
            plain,
            reordered,
            auto,
        }
    })
}
fn index(wire: &[u8]) -> O4Index {
    O4Index::read(&mut &wire[..], usize::MAX).unwrap()
}
fn file(bytes: &[u8]) -> File {
    let mut f = tempfile::tempfile().unwrap();
    f.write_all(bytes).unwrap();
    f
}
fn check(f: &File, apk: &[u8]) {
    assert_eq!(f.metadata().unwrap().len(), apk.len() as u64);
    let mut data = vec![0; apk.len()];
    f.read_exact_at(&mut data, 0).unwrap();
    assert!(data == apk)
}
struct Drip<'a>(&'a [u8]);
impl Read for Drip<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = b.len().min(17);
        self.0.read(&mut b[..n])
    }
}
#[test]
fn layouts_roundtrip_with_short_network_reads() {
    let f = fixture();
    assert_eq!(O4_BUFFER_BUDGET, 178 << 20);
    assert!(!index(&f.plain).reordered());
    assert!(index(&f.reordered).reordered());
    assert_eq!(f.auto.len(), f.plain.len().min(f.reordered.len()));
    for data in [&f.plain, &f.reordered, &f.auto] {
        let idx = index(data);
        assert_eq!(idx.archive_bytes(), data.len() as u64);
        assert_eq!(idx.apk_bytes(), f.apk.len());
        assert!(idx.groups().len() >= 4);
        assert_eq!(idx.minimum_budget(), 46 << 20);
        assert_eq!(idx.decoder_slots(4, O4_BUFFER_BUDGET).unwrap(), 4);
        assert_eq!(idx.decoder_slots(4, O4_BUFFER_BUDGET - 1).unwrap(), 3);
        assert_eq!(idx.decoder_slots(4, 90 << 20).unwrap(), 2);
        assert_eq!(idx.decoder_slots(4, (90 << 20) - 1).unwrap(), 1);
        assert_eq!(idx.decoder_slots(16, idx.minimum_budget()).unwrap(), 1);
        for n in [1, 4, 8] {
            let c = Codec::new(n).unwrap();
            let out = file(&[]);
            let input = file(data);
            c.restore_file(&input, &out, f.apk.len()).unwrap();
            check(&out, &f.apk);
            let output = file(&[]);
            c.restore_to_file(Drip(data), &output, f.apk.len()).unwrap();
            check(&output, &f.apk);
            assert!(c
                .restore_stream(&data[..], io::sink(), f.apk.len())
                .is_err());
            assert!(c
                .restore_file_segment(&input, &out, 0, f.apk.len())
                .is_err());
            check(&out, &f.apk);
        }
    }
}
#[test]
fn budget_and_length_are_checked_before_writes() {
    let f = fixture();
    let idx = index(&f.reordered);
    let input = file(&f.reordered);
    let min = idx.minimum_budget();
    let out = file(&[]);
    assert!(idx.decoder_slots(4, min - 1).is_err());
    if let Ok(c) = Codec::with_stream_budget(4, min - 1) {
        assert!(c.restore_file(&input, &out, f.apk.len()).is_err());
    }
    assert_eq!(out.metadata().unwrap().len(), 0);
    let c = Codec::with_stream_budget(4, min).unwrap();
    assert!(c.restore_file(&input, &out, f.apk.len() - 1).is_err());
    c.restore_file(&input, &out, f.apk.len()).unwrap();
    check(&out, &f.apk);
    let c = Codec::new(4).unwrap();
    for opt in [
        O4Options {
            quality: 12,
            ..Default::default()
        },
        O4Options {
            group_bytes: 0,
            ..Default::default()
        },
    ] {
        assert!(c.pack_o4(&f.apk, opt).is_err());
    }
}
#[test]
fn groups_are_disjoint_and_retryable_across_reopen() {
    let f = fixture();
    let c = Codec::new(4).unwrap();
    for data in [&f.plain, &f.reordered] {
        let output = file(&[]);
        let idx = index(data);
        let all = idx.parts(None).unwrap();
        let n = all.len();
        assert!(idx.parts(Some(n + 1)).is_err());
        assert!(idx.parts(Some(0)).is_err());
        let grouped = idx.parts(Some(3)).unwrap();
        let mut payload = data[idx.index_bytes()..].to_vec();
        let mut out = Vec::new();
        let mut input = &payload[..];
        for p in &grouped {
            let at = out.len();
            idx.copy_groups(p.first_group, p.group_count, &mut input, &mut out)
                .unwrap();
            assert_eq!((out.len() - at) as u64, p.source_length);
        }
        assert!(input.is_empty() && payload == out);
        let part = |id: usize| {
            let p = &all[id];
            let start = p.source_offset as usize;
            &data[start..start + p.source_length as usize]
        };
        let session = c.open_o4_session(idx, output.try_clone().unwrap()).unwrap();
        let mut broken = part(0).to_vec();
        broken.pop();
        assert!(session.restore_group(0, &broken[..]).is_err());
        assert!(session.restore_group(0, part(1)).is_err());
        assert!(session.restore_groups(usize::MAX, 1, part(0)).is_err());
        assert!(session.restore_group(0, &payload[..]).is_err());
        assert!(session.finish().is_err());
        session.restore_group(0, part(0)).unwrap();
        session.restore_group(1, part(1)).unwrap();
        assert!(session.restore_group(1, part(1)).is_err());
        session.sync_data().unwrap();
        drop(session);
        let session = c
            .open_o4_session(index(data), output.try_clone().unwrap())
            .unwrap();
        assert!(session.reuse_group(0).unwrap() && session.reuse_group(1).unwrap());
        std::thread::scope(|scope| {
            for id in (2..n).rev() {
                let current = &session;
                let p = part(id);
                scope.spawn(move || current.restore_group(id, Drip(p)).unwrap());
            }
        });
        assert_eq!(session.finish().unwrap(), f.apk.len());
        drop(session);
        check(&output, &f.apk);
        let wrong = vec![0u8; f.apk.len()];
        output.write_all_at(&wrong, 0).unwrap();
        let retry = c
            .open_o4_session(index(data), output.try_clone().unwrap())
            .unwrap();
        assert!(!retry.reuse_group(0).unwrap());
        retry.restore_groups(0, n, &payload[..]).unwrap();
        check(&output, &f.apk);
        payload[0] ^= 0x40;
        assert!(retry
            .index()
            .copy_groups(0, n, &payload[..], io::sink())
            .is_err());
    }
}
#[test]
fn malformed_directories_and_payloads_are_rejected() {
    let f = fixture();
    let wire = &f.reordered;
    let check_bad = |bad: &[u8]| {
        let c = Codec::new(4).unwrap();
        assert!(c.restore_file(&file(bad), &file(&[]), f.apk.len()).is_err());
        assert!(c.restore_to_file(bad, &file(&[]), f.apk.len()).is_err());
    };
    let idx = index(wire);
    for i in [
        0,
        15,
        16,
        17,
        20,
        idx.index_bytes() - 1,
        idx.index_bytes(),
        wire.len() - 1,
    ] {
        check_bad(&wire[..i])
    }
    for i in [21, idx.index_bytes() - 1, idx.index_bytes(), wire.len() - 5] {
        let mut bad = wire.clone();
        bad[i] ^= 1;
        check_bad(&bad)
    }
    let mut extra = wire.clone();
    extra.push(0);
    check_bad(&extra);
    // Recompress mutated directories with a correct outer checksum.
    let table = zstd::bulk::decompress(&wire[21..idx.index_bytes()], 384 << 10).unwrap();
    let count = u32::from_le_bytes(table[4..8].try_into().unwrap()) as usize;
    let desc = 8 + count * 8;
    for i in 0..7 {
        let mut v = table.clone();
        match i {
            0 => v.copy_within(8..16, 16),
            1 => v[8..16].fill(0xff),
            2 => v[..4].fill(0xff),
            3 => v[desc..desc + 4].fill(0),
            4 => v[desc + 12..desc + 16].fill(0xff),
            5 => v[desc + 20] ^= 0x40,
            _ => v[desc + 16] ^= 0x10,
        }
        let mut z = zstd::bulk::Compressor::new(3).unwrap();
        z.include_checksum(true).unwrap();
        let frame = z.compress(&v).unwrap();
        let mut bad = wire[..17].to_vec();
        bad.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        bad.extend_from_slice(&frame);
        bad.extend_from_slice(&wire[idx.index_bytes()..]);
        check_bad(&bad)
    }
}
#[test]
fn legacy_stream_to_new_file_is_exact() {
    let c = Codec::new(2).unwrap();
    let apk = super::zip(&[(0, b"contents", 8)]);
    let wire = c.pack(&apk, 2).unwrap().0;
    let out = file(&[]);
    c.restore_to_file(Drip(&wire), &out, apk.len()).unwrap();
    check(&out, &apk);
}

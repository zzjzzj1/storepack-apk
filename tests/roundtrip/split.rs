use super::{packets, zip};
use apk_replay::{plan_split, Codec};
use serde_json::Value;
use std::fs;
use std::io::{self, Cursor};
use std::path::Path;
use std::process::{Command, Output};

pub(super) fn check_individual_frames(codec: &Codec, apk: &[u8], wire: &[u8]) {
    let count = packets(wire).len();
    let mut source = Cursor::new(wire);
    let parts = plan_split(&mut source, count).unwrap();
    assert_eq!(parts.len(), count);
    let mut dst = vec![0; apk.len()];
    for part in parts.iter().rev() {
        assert_eq!(part.frame_count, 1);
        let mut data = Vec::new();
        part.write_to(&mut source, &mut data).unwrap();
        let pos = part.apk_offset as usize;
        let n = part.apk_length as usize;
        codec.restore_into(&data, &mut dst[pos..pos + n]).unwrap();
    }
    assert_eq!(dst, apk);
}

fn split(input: &Path, output: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_storepack-apk"))
        .arg("split")
        .arg(input)
        .arg(output)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn standalone_parts_keep_packet_bytes_and_manifest_offsets() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("应用.apkr");
    let large = vec![42; 9 << 20];
    let apk = zip(&[(0, &large, large.len() as u32), (0, b"text", 4)]);
    let codec = Codec::new(2).unwrap();
    let (wire, stats) = codec.pack(&apk, 1).unwrap();
    assert!(stats.groups >= 3);
    assert!(packets(&wire).iter().any(|r| r.0 == 68));
    fs::write(&input, &wire).unwrap();
    for count in [1, 2, stats.groups] {
        let dir = tmp.path().join(format!("parts {count}"));
        let result = split(&input, &dir, &["--parts", &count.to_string()]);
        assert!(result.status.success(), "{result:?}");
        let json = fs::read(dir.join("manifest.json")).unwrap();
        let m: Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(m["version"], 1);
        assert_eq!(m["apkrLength"], wire.len());
        assert_eq!(m["apkLength"], apk.len());
        assert_eq!(m["partCount"], count);
        assert_eq!(m["frameCount"], stats.groups);
        let parts = m["parts"].as_array().unwrap();
        assert_eq!(parts.len(), count);
        let (mut src, mut dst, mut frames) = (16, 0, 0);
        for (index, p) in parts.iter().enumerate() {
            let bytes = fs::read(dir.join(p["file"].as_str().unwrap())).unwrap();
            let len = bytes.len() - 16;
            assert_eq!(p["index"], index);
            assert_eq!(p["apkrLength"], bytes.len());
            assert_eq!(p["apkOffset"], dst);
            assert_eq!(p["sourceOffset"], src);
            assert_eq!(p["sourceLength"], len);
            assert_eq!(bytes[16..], wire[src..src + len]);
            if count == 1 {
                assert_eq!(bytes, wire);
            }
            let nframes = packets(&bytes).len();
            assert!(nframes > 0);
            assert_eq!(p["frameCount"], nframes);
            let n = p["apkLength"].as_u64().unwrap() as usize;
            let mut restored = Vec::new();
            assert_eq!(
                codec.restore_stream(&bytes[..], &mut restored, n).unwrap(),
                n
            );
            assert_eq!(restored, apk[dst..dst + n]);
            src += len;
            dst += n;
            frames += nframes;
        }
        assert_eq!((src, dst, frames), (wire.len(), apk.len(), stats.groups));
        assert!(!split(&input, &dir, &["-n", "1"]).status.success());
        assert_eq!(fs::read(dir.join("manifest.json")).unwrap(), json);
    }
}

#[test]
fn invalid_inputs_never_publish_partial_output() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("input.apkr");
    let dir = tmp.path().join("parts");
    let (wire, stats) = Codec::new(1)
        .unwrap()
        .pack(&zip(&[(0, b"x", 1)]), 1)
        .unwrap();
    assert_eq!(stats.groups, 1);
    fs::write(&input, &wire).unwrap();
    for args in [
        &[][..],
        &["-n", "0"],
        &["--parts", "2"],
        &["-n", "-1"],
        &["--parts", "1", "-n", "2"],
        &["--parts", "1", "--threads", "2"],
    ] {
        assert!(!split(&input, &dir, args).status.success());
        assert!(!dir.exists());
    }
    let mut corrupt = wire.clone();
    corrupt[16 + 13] ^= 1;
    let mut extra = wire.clone();
    extra.push(0);
    for bad in [&wire[..8], &wire[..wire.len() - 1], &corrupt, &extra] {
        fs::write(&input, bad).unwrap();
        assert!(!split(&input, &dir, &["-n", "1"]).status.success());
        assert!(!dir.exists());
    }
    let part = plan_split(&mut Cursor::new(&wire), 1).unwrap()[0];
    let mut shortened = Cursor::new(&wire[..wire.len() - 1]);
    let err = part.write_to(&mut shortened, &mut io::sink()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

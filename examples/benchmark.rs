//! Release benchmark. Progress goes to stderr and machine-readable results to stdout.
use apk_replay::Codec;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env,
    error::Error,
    fs,
    io::{BufReader, Read, Write},
    path::Path,
    time::Instant,
};

fn seconds_since(start: Instant) -> f64 {
    start.elapsed().as_secs_f64()
}
fn direct_stream(source: fs::File, mut target: impl Write) -> Result<(), Box<dyn Error>> {
    let mut decoder = zstd::stream::read::Decoder::new(source)?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = decoder.read(&mut buf)?;
        if n == 0 {
            break;
        }
        target.write_all(&buf[..n])?;
    }
    Ok(())
}
fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() != 6 {
        return Err(
            "benchmark ORIGINAL.apk DIRECT.zst REPLAY.apkr SCRATCH_DIR ROUNDS THREADS_CSV".into(),
        );
    }
    let original = fs::read(&args[0])?;
    let size = original.len();
    let rounds = args[4].parse::<usize>()?;
    if rounds == 0 {
        return Err("need at least one measured round".into());
    }
    let mut cases = vec![("direct".to_owned(), None)];
    for n in args[5].split(',') {
        let threads = n.parse::<usize>()?;
        let codec = Codec::new(threads)?;
        cases.push((format!("replay_{}", codec.threads()), Some(codec)));
    }
    let mut rows = BTreeMap::<String, Vec<Value>>::new();
    let dir = Path::new(&args[3]);
    let work = tempfile::tempdir_in(dir)?;
    for round in 0..=rounds {
        for i in 0..cases.len() {
            let (name, codec) = &cases[(i + round) % cases.len()];
            let source = if codec.is_some() { &args[2] } else { &args[1] };
            let output = work.path().join("restored.apk");
            let bytes = fs::read(source)?;
            let start = Instant::now();
            let restored = match codec {
                Some(c) => c.restore(&bytes, size)?,
                None => zstd::bulk::decompress(&bytes, size)?,
            };
            let pipeline = seconds_since(start);
            if restored != original {
                return Err(format!("{name} in-memory output differs").into());
            }
            drop(restored);
            let t = Instant::now();
            let file = fs::File::open(source)?;
            let mut out = fs::File::create_new(&output)?;
            match codec {
                Some(c) => {
                    c.restore_stream(BufReader::new(file), &mut out, size)?;
                }
                None => direct_stream(file, &mut out)?,
            }
            drop(out);
            let file_total = seconds_since(t);
            if fs::read(&output)? != original {
                return Err(format!("{name} file output differs").into());
            }
            fs::remove_file(&output)?;
            let (outer, replay) = if let Some(c) = codec {
                let (restored, p) = c.restore_profiled(&bytes, size)?;
                if restored != original {
                    return Err("profiled output differs".into());
                }
                (p.zstd.as_secs_f64(), p.replay.as_secs_f64())
            } else {
                (pipeline, 0.0)
            };
            eprintln!("round={round} {name} zstd={outer:.3}s replay={replay:.3}s pipeline={pipeline:.3}s file={file_total:.3}s");
            if round != 0 {
                rows.entry(name.clone())
                    .or_default()
                    .push(json!({"zstd_s":outer,"replay_s":replay,
                    "memory_total_s":pipeline,"file_total_s":file_total}));
            }
        }
    }
    let mut medians = BTreeMap::new();
    for (name, values) in &rows {
        let mut stats = BTreeMap::new();
        for key in ["zstd_s", "replay_s", "memory_total_s", "file_total_s"] {
            let mut samples: Vec<_> = values.iter().map(|v| v[key].as_f64().unwrap()).collect();
            samples.sort_by(f64::total_cmp);
            let m = samples.len() / 2;
            stats.insert(
                key,
                if samples.len() % 2 == 1 {
                    samples[m]
                } else {
                    (samples[m - 1] + samples[m]) / 2.
                },
            );
        }
        medians.insert(name, stats);
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "original_bytes":size,"direct_bytes":fs::metadata(&args[1])?.len(),
            "replay_bytes":fs::metadata(&args[2])?.len(),"zstd_version":zstd::zstd_safe::version_string(),
            "warmups_per_case":1,"measured_rounds":rounds,"rotated_case_order":true,
            "method":"Warm filesystem cache. Both paths use the same libzstd and filesystem. Memory time uses preloaded input and includes reconstruction. File time covers opening, reading, decoding, writing and closing files, excluding fsync, atomic publication and reusable pool startup. Zstd and replay stages are measured separately. All outputs are compared byte for byte with the original outside timing.",
            "medians":medians,"runs":rows
        }))?
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

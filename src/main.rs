use apk_replay::{Codec, O3Options, Optimization, PackOptions};
#[path = "cli/split.rs"]
mod split;

use std::{
    env,
    error::Error,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Instant,
};

const USAGE: &str = "\
StorePack APK — lossless APK distribution for Android app stores

Usage:
  storepack-apk pack INPUT.apk OUTPUT.apkr [-O1|-O2] [--threads N] [--level N] [--chunk-stored true|false]
  storepack-apk pack INPUT.apk OUTPUT.apkr -O3 [--threads N] [--level N] [--frame-mib N|--single-frame]
  storepack-apk split INPUT.apkr OUTPUT_DIR --parts N|auto
  storepack-apk restore INPUT.apkr OUTPUT.apk [--threads N] [--max-bytes N] [--buffer-mib N]

  -O1             Huffman-only transformation (default)
  -O2             Also transform DEX and ARM64 SO, including STORED entries
  -O3             Compare two predictors and share Zstd history inside each group
  --threads N     Worker count (zero or omitted: pack auto, restore 4)
  --level N       Server-side Zstd compression level (default: O1/O2 19, O3 22)
  --frame-mib N   O3 target in restored APK MiB (default: 128, record aligned)
  --single-frame  O3 with one Zstd frame and no intermediate restart point
  --chunk-stored  Split ordinary STORED entries larger than 8 MiB into 32 MiB frames
                  (true, default), or encode one frame per large entry (false)
  -n, --parts     N standalone APKR files and manifest.json without recompression
                  (1 to the number of frames, or auto for one part per frame)
  --max-bytes N   Maximum restored APK size in bytes (default: 4294967296 on 64-bit)
  --buffer-mib N  Fixed in-flight packet budget in MiB (minimum: 25)
                  Default: 40 MiB for O1, 100 MiB for structured O2, 133 MiB for O3
                  O3 requires space for the Zstd window plus at least one record
  -h, --help      Print help
  -V, --version   Print version

Each command requires a new output path. An existing file or directory is preserved.";
fn output_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let command = args.next().ok_or(USAGE)?;
    if command == "--version" || command == "-V" {
        println!("storepack-apk {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if command == "--help" || command == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    if command != "pack" && command != "restore" && command != "split" {
        return Err(USAGE.into());
    }
    let input = args.next().ok_or(USAGE)?;
    if input == "--help" || input == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    let input = PathBuf::from(input);
    let output = PathBuf::from(args.next().ok_or(USAGE)?);
    let mut threads = 0;
    let mut parts = None;
    let mut pack = PackOptions::default();
    let mut o3 = O3Options::default();
    let mut framing_set = false;
    let mut chunk_set = false;
    let mut optimization = None;
    let mut budget = None;
    let mut limit = usize::try_from(4u64 << 30).unwrap_or(usize::MAX);
    while let Some(option) = args.next() {
        if command == "pack" && matches!(option.to_str(), Some("-O1" | "-O2" | "-O3")) {
            if optimization.is_some() {
                return Err("specify only one optimization level".into());
            }
            optimization = Some(if option == "-O3" {
                Optimization::O3
            } else if option == "-O2" {
                Optimization::O2
            } else {
                Optimization::O1
            });
            continue;
        }
        if command == "pack" && option == "--single-frame" {
            if framing_set {
                return Err("specify only one O3 framing option".into());
            }
            framing_set = true;
            o3.frame_bytes = None;
            continue;
        }
        let value = args.next().ok_or(USAGE)?.into_string().map_err(|_| USAGE)?;
        match option.to_str() {
            Some("-n" | "--parts") if command == "split" => {
                if parts.is_some() {
                    return Err("specify --parts only once".into());
                }
                parts = Some(if value == "auto" {
                    split::Count::Auto
                } else {
                    split::Count::Exact(value.parse()?)
                });
            }
            Some("--threads") if command != "split" => threads = value.parse()?,
            Some("--level") if command == "pack" => {
                pack.level = value.parse()?;
                o3.level = pack.level;
            }
            Some("--chunk-stored") if command == "pack" => {
                chunk_set = true;
                pack.chunk_stored = value.parse()?;
            }
            Some("--frame-mib") if command == "pack" => {
                if framing_set {
                    return Err("specify only one O3 framing option".into());
                }
                framing_set = true;
                o3.frame_bytes = Some(
                    value
                        .parse::<usize>()?
                        .checked_mul(1 << 20)
                        .filter(|&n| n != 0)
                        .ok_or("invalid O3 frame size")?,
                );
            }
            Some("--max-bytes") if command == "restore" => limit = value.parse()?,
            Some("--buffer-mib") if command == "restore" => {
                budget = Some(
                    value
                        .parse::<usize>()?
                        .checked_mul(1 << 20)
                        .ok_or("streaming buffer size overflows")?,
                );
            }
            _ => return Err(USAGE.into()),
        }
    }
    let policy = optimization.unwrap_or_default();
    if framing_set && policy != Optimization::O3 {
        return Err("--frame-mib and --single-frame require -O3".into());
    }
    if chunk_set && policy == Optimization::O3 {
        return Err("--chunk-stored applies only to -O1 and -O2".into());
    }
    if output.try_exists()? {
        return Err(format!("output already exists: {}", output.display()).into());
    }
    let start = Instant::now();
    if command == "split" {
        let count = parts.ok_or("split requires --parts N|auto")?;
        let (input_bytes, output_bytes, count) = split::run(&input, &output, count)?;
        println!(
            "input_bytes={input_bytes} output_bytes={output_bytes} parts={count} seconds={:.4}",
            start.elapsed().as_secs_f64()
        );
        return Ok(());
    }
    let codec = match (command == "pack", budget) {
        (true, _) => Codec::for_packing(threads)?,
        (false, Some(n)) => Codec::with_stream_budget(threads, n)?,
        (false, None) => Codec::new(threads)?,
    };
    let input_bytes = fs::metadata(&input)?.len();
    let mut temp = tempfile::NamedTempFile::new_in(output_parent(&output))?;
    let output_bytes = if command == "pack" {
        let data = fs::read(&input)?;
        let (wire, stats) = if policy == Optimization::O3 {
            codec.pack_o3(&data, o3)?
        } else {
            codec.pack_with_optimization(&data, pack, policy)?
        };
        temp.write_all(&wire)?;
        println!(
            "groups={} deflate_entries={} transformed_entries={} plan_bytes={}",
            stats.groups, stats.deflate_entries, stats.transformed_entries, stats.plan_bytes
        );
        if policy != Optimization::O1 {
            println!(
                "structured_entries={} structured_stored_entries={}",
                stats.structured_entries, stats.structured_stored_entries
            );
        }
        wire.len()
    } else {
        let source = fs::File::open(input)?;
        #[cfg(unix)]
        let restored = if source.metadata()?.is_file() {
            codec.restore_file(&source, temp.as_file(), limit)?
        } else {
            codec.restore_stream(io::BufReader::new(source), &mut temp, limit)?
        };
        #[cfg(not(unix))]
        let restored = codec.restore_stream(io::BufReader::new(source), &mut temp, limit)?;
        restored
    };
    temp.persist_noclobber(&output).map_err(|e| e.error)?;
    println!(
        "input_bytes={} output_bytes={} threads={} seconds={:.4}",
        input_bytes,
        output_bytes,
        codec.threads(),
        start.elapsed().as_secs_f64()
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

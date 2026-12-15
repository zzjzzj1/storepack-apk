use apk_replay::{Codec, PackOptions};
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
  storepack-apk pack INPUT.apk OUTPUT.apkr [--threads N] [--level N] [--chunk-stored true|false]
  storepack-apk restore INPUT.apkr OUTPUT.apk [--threads N] [--max-bytes N] [--buffer-mib N]

  --threads N     Worker count (zero or omitted: pack auto, restore 4)
  --level N       Server-side Zstd compression level (default: 19)
  --chunk-stored  Split STORED entries larger than 8 MiB into 32 MiB frames
                  (true, default), or encode one frame per large entry (false)
  --max-bytes N   Maximum restored APK size in bytes (default: 4294967296 on 64-bit)
  --buffer-mib N  Shared in-flight packet buffer budget in MiB (minimum: 25, default: 40)
  -h, --help      Print help
  -V, --version   Print version

Both commands create a new output file. An existing output is preserved.";
fn temporary_output(path: &Path) -> io::Result<tempfile::NamedTempFile> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    tempfile::NamedTempFile::new_in(dir)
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
    if command != "pack" && command != "restore" {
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
    let mut pack = PackOptions::default();
    let mut budget = None;
    let mut limit = usize::try_from(4u64 << 30).unwrap_or(usize::MAX);
    while let Some(option) = args.next() {
        let value = args.next().ok_or(USAGE)?.into_string().map_err(|_| USAGE)?;
        match option.to_str() {
            Some("--threads") => threads = value.parse()?,
            Some("--level") if command == "pack" => pack.level = value.parse()?,
            Some("--chunk-stored") if command == "pack" => pack.chunk_stored = value.parse()?,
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
    if output.try_exists()? {
        return Err(format!("output already exists: {}", output.display()).into());
    }
    let start = Instant::now();
    let codec = match (command == "pack", budget) {
        (true, _) => Codec::for_packing(threads)?,
        (false, Some(n)) => Codec::with_stream_budget(threads, n)?,
        (false, None) => Codec::new(threads)?,
    };
    let input_bytes = fs::metadata(&input)?.len();
    let mut temp = temporary_output(&output)?;
    let output_bytes = if command == "pack" {
        let data = fs::read(&input)?;
        let (wire, stats) = codec.pack_with_options(&data, pack)?;
        temp.write_all(&wire)?;
        println!(
            "groups={} deflate_entries={} transformed_entries={} plan_bytes={}",
            stats.groups, stats.deflate_entries, stats.transformed_entries, stats.plan_bytes
        );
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

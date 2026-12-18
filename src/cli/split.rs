use apk_replay::{plan_split, plan_split_auto, SplitPart};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;

pub(super) enum Count {
    Exact(usize),
    Auto,
}

pub(super) fn run(input: &Path, output: &Path, count: Count) -> io::Result<(u64, u64, usize)> {
    let mut source = File::open(input)?;
    let input_bytes = source.metadata()?.len();
    let parts = match count {
        Count::Exact(n) => plan_split(&mut source, n)?,
        Count::Auto => plan_split_auto(&mut source)?,
    };
    let count = parts.len();
    let staging = tempfile::Builder::new()
        .prefix(".storepack-split-")
        .tempdir_in(super::output_parent(output))?;
    let mut output_bytes = 0u64;
    for (i, part) in parts.iter().enumerate() {
        let mut dst = File::create_new(staging.path().join(filename(i, count)))?;
        part.write_to(&mut source, &mut dst)?;
        output_bytes = output_bytes
            .checked_add(part.apkr_length())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "total part size overflow")
            })?;
    }
    let mut manifest = BufWriter::new(File::create_new(staging.path().join("manifest.json"))?);
    write_manifest(&mut manifest, &parts, input_bytes)?;
    manifest.flush()?;
    drop(manifest);

    // Never expose a partial set of parts or a manifest with missing files.
    if output.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "split output already exists",
        ));
    }
    fs::rename(staging.path(), output)?;
    drop(staging.keep());
    Ok((input_bytes, output_bytes, count))
}

fn filename(index: usize, count: usize) -> String {
    let width = count.to_string().len().max(4);
    format!("part-{index:0width$}.apkr")
}

// Values are decimal integers and generated ASCII basenames only. Do not
// interpolate user paths or other free-form text into this manifest.
fn write_manifest(out: &mut impl Write, parts: &[SplitPart], source_bytes: u64) -> io::Result<()> {
    let count = parts.len();
    let apk_bytes: u64 = parts.iter().map(|p| p.apk_length).sum();
    let frames: usize = parts.iter().map(|p| p.frame_count).sum();
    writeln!(out, "{{")?;
    writeln!(out, r#"  "version": 1,"#)?;
    writeln!(out, r#"  "apkrLength": {source_bytes},"#)?;
    writeln!(out, r#"  "apkLength": {apk_bytes},"#)?;
    writeln!(out, r#"  "frameCount": {frames},"#)?;
    writeln!(out, r#"  "partCount": {count},"#)?;
    writeln!(out, r#"  "parts": ["#)?;
    for (i, part) in parts.iter().enumerate() {
        let file = filename(i, count);
        writeln!(out, "    {{")?;
        writeln!(out, r#"      "index": {i}, "file": "{file}","#)?;
        writeln!(out, r#"      "apkrLength": {},"#, part.apkr_length())?;
        writeln!(
            out,
            r#"      "apkOffset": {}, "apkLength": {},"#,
            part.apk_offset, part.apk_length
        )?;
        writeln!(
            out,
            r#"      "sourceOffset": {}, "sourceLength": {},"#,
            part.source_offset, part.source_length
        )?;
        writeln!(out, r#"      "frameCount": {}"#, part.frame_count)?;
        writeln!(out, "    }}{}", if i + 1 == count { "" } else { "," })?;
    }
    writeln!(out, "  ]\n}}")
}

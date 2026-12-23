use apk_replay::{plan_split, plan_split_auto, O4Index, SplitPart};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, Write};
use std::path::Path;

pub(super) enum Count {
    Exact(usize),
    Auto,
}

pub(super) fn run(input: &Path, output: &Path, count: Count) -> io::Result<(u64, u64, usize)> {
    let mut source = File::open(input)?;
    let input_bytes = source.metadata()?.len();
    if input_bytes >= 17 {
        let mut prefix = [0; 17];
        source.read_exact(&mut prefix)?;
        source.rewind()?;
        if O4Index::matches(&prefix) {
            return split_o4(source, output, input_bytes, count);
        }
    }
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

    publish(staging, output)?;
    Ok((input_bytes, output_bytes, count))
}

fn publish(staging: tempfile::TempDir, output: &Path) -> io::Result<()> {
    // Never expose a partial set of parts or a manifest with missing files.
    if output.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "split output already exists",
        ));
    }
    fs::rename(staging.path(), output)?;
    drop(staging.keep());
    Ok(())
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

fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}

fn split_o4(
    mut src: File,
    output: &Path,
    input_bytes: u64,
    count: Count,
) -> io::Result<(u64, u64, usize)> {
    let index = O4Index::read(&mut src, usize::MAX)?;
    if input_bytes != index.archive_bytes() {
        return Err(invalid("wrong O4 archive length"));
    }
    let parts = index.parts(match count {
        Count::Auto => None,
        Count::Exact(n) => Some(n),
    })?;
    let staging = tempfile::Builder::new()
        .prefix(".storepack-split-")
        .tempdir_in(super::output_parent(output))?;
    let root = staging.path();
    src.rewind()?;
    let index_len = index.index_bytes() as u64;
    if io::copy(
        &mut Read::by_ref(&mut src).take(index_len),
        &mut File::create_new(root.join("index.apkr"))?,
    )? != index_len
    {
        return Err(invalid("short O4 index"));
    }
    let mut m = BufWriter::new(File::create_new(root.join("manifest.json"))?);
    writeln!(m, "{{")?;
    writeln!(
        m,
        r#"  "version": 2, "mode": "O4", "index": "index.apkr", "indexLength": {index_len},"#
    )?;
    writeln!(
        m,
        r#"  "apkrLength": {input_bytes}, "apkLength": {}, "groupCount": {}, "partCount": {},"#,
        index.apk_bytes(),
        index.groups().len(),
        parts.len()
    )?;
    writeln!(m, r#"  "parts": ["#)?;
    for (i, p) in parts.iter().enumerate() {
        let name = format!("part-{i:04}.spg");
        index.copy_groups(
            p.first_group,
            p.group_count,
            &mut src,
            File::create_new(root.join(&name))?,
        )?;
        let comma = if i + 1 == parts.len() { "" } else { "," };
        writeln!(
            m,
            r#"    {{"index": {i}, "file": "{name}", "firstGroup": {}, "groupCount": {}, "sourceOffset": {}, "sourceLength": {}, "apkLength": {}}}{comma}"#,
            p.first_group, p.group_count, p.source_offset, p.source_length, p.apk_length
        )?;
    }
    writeln!(m, "  ]\n}}")?;
    m.flush()?;
    drop(m);
    publish(staging, output)?;
    Ok((input_bytes, input_bytes, parts.len()))
}

#[cfg(unix)]
pub(super) fn restore_o4_dir(
    codec: &apk_replay::Codec,
    root: &Path,
    dst: &File,
    limit: usize,
) -> io::Result<(u64, usize)> {
    let mut header = File::open(root.join("index.apkr"))?;
    let index = O4Index::read(&mut header, limit)?;
    if header.metadata()?.len() != index.index_bytes() as u64 {
        return Err(invalid("wrong O4 index length"));
    }
    let bytes = index.archive_bytes();
    let mut parts = 0usize;
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        if name
            .to_str()
            .is_some_and(|s| s.starts_with("part-") && s.ends_with(".spg"))
        {
            parts += 1
        }
    }
    let ranges = index.parts(Some(parts))?;
    let session = codec.open_o4_session(index, dst.try_clone()?)?;
    for (i, p) in ranges.into_iter().enumerate() {
        let file = File::open(root.join(format!("part-{i:04}.spg")))?;
        if file.metadata()?.len() != p.source_length {
            return Err(invalid("wrong O4 part length"));
        }
        session.restore_groups(p.first_group, p.group_count, file)?;
    }
    Ok((bytes, session.finish()?))
}

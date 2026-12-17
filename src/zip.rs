//! Locate payloads through the central directory. All bytes outside these exact
//! ranges (including data descriptors, padding and the APK signing block) pass through.
use crate::bytes::{invalid, Cursor, Result};
use crate::structured::Kind;
use std::ops::Range;

pub(crate) struct Entry {
    pub range: Range<usize>,
    pub expanded: u64,
    pub stored: bool,
    pub kind: Option<Kind>,
}

fn le16(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(b[i..i + 2].try_into().unwrap())
}
fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn le64(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
fn address(n: u64) -> Result<usize> {
    usize::try_from(n).map_err(|_| invalid("ZIP address too large"))
}
fn window(b: &[u8], i: usize, n: usize) -> Result<&[u8]> {
    b.get(i..)
        .and_then(|s| s.get(..n))
        .ok_or_else(|| invalid("ZIP range out of bounds"))
}
fn zip64_extra(extra: &[u8]) -> Result<Cursor<'_>> {
    let mut c = Cursor(extra);
    while !c.0.is_empty() {
        let hdr = c.take(4)?;
        let field = c.take(le16(hdr, 2) as usize)?;
        if le16(hdr, 0) == 1 {
            return Ok(Cursor(field));
        }
    }
    Err(invalid("missing ZIP64 extra field"))
}
fn extended(v: u32, field: &mut Cursor<'_>) -> Result<u64> {
    if v != u32::MAX {
        Ok(v.into())
    } else {
        Ok(le64(field.take(8)?, 0))
    }
}

pub(crate) fn entries(apk: &[u8], stored_threshold: usize, structured: bool) -> Result<Vec<Entry>> {
    let signature = b"PK\x05\x06";
    let search = apk.len().saturating_sub(65535 + 22);
    let end = (search..apk.len().saturating_sub(21))
        .rev()
        .find(|&p| {
            apk[p..].starts_with(signature) && apk.len() - p == 22 + le16(apk, p + 20) as usize
        })
        .ok_or_else(|| invalid("ZIP end of central directory not found"))?;
    let e = &apk[end..];
    if le16(e, 4) != 0 || le16(e, 6) != 0 || le16(e, 8) != le16(e, 10) {
        return Err(invalid("multi-disk ZIP is unsupported"));
    }
    let (mut count, mut size, mut offset) = (
        u64::from(le16(e, 10)),
        u64::from(le32(e, 12)),
        u64::from(le32(e, 16)),
    );
    if end >= 20 && &apk[end - 20..end - 16] == b"PK\x06\x07" {
        let locator = &apk[end - 20..end];
        if le32(locator, 4) != 0 || le32(locator, 16) != 1 {
            return Err(invalid("multi-disk ZIP64 is unsupported"));
        }
        let h = window(&apk[..end - 20], address(le64(locator, 8))?, 56)?;
        if &h[..4] != b"PK\x06\x06"
            || le64(h, 4) < 44
            || le32(h, 16) != 0
            || le32(h, 20) != 0
            || le64(h, 24) != le64(h, 32)
        {
            return Err(invalid("invalid ZIP64 directory"));
        }
        count = le64(h, 32);
        size = le64(h, 40);
        offset = le64(h, 48);
    }
    let cd = address(offset)?;
    let mut dir = Cursor(window(&apk[..end], cd, address(size)?)?);
    if count > size / 46 {
        return Err(invalid("impossible ZIP entry count"));
    }
    let mut entries = Vec::new();
    for _ in 0..count {
        let h = dir.take(46)?;
        if &h[..4] != b"PK\x01\x02" {
            return Err(invalid("invalid central directory record"));
        }
        let name = dir.take(le16(h, 28) as usize)?;
        let extra = dir.take(le16(h, 30) as usize)?;
        dir.take(le16(h, 32) as usize)?;
        let method = le16(h, 10);
        let stored = method == 0;
        let encrypted = le16(h, 8) & 0x41;
        if !stored && (method != 8 || encrypted != 0) {
            continue;
        }
        let kind = if structured && encrypted == 0 {
            Kind::from_name(name)
        } else {
            None
        };
        let (u, c, o) = (le32(h, 24), le32(h, 20), le32(h, 42));
        if stored && kind.is_none() && c != u32::MAX && u64::from(c) <= stored_threshold as u64 {
            continue;
        }
        let mut x = if [u, c, o].contains(&u32::MAX) || le16(h, 34) == u16::MAX {
            zip64_extra(extra)?
        } else {
            Cursor(&[])
        };
        let expanded = extended(u, &mut x)?;
        let clen = address(extended(c, &mut x)?)?;
        if stored && kind.is_none() && clen <= stored_threshold {
            continue;
        }
        let local = address(extended(o, &mut x)?)?;
        let disk = match le16(h, 34) {
            u16::MAX => x.u32()?,
            n => u32::from(n),
        };
        if disk != 0 {
            return Err(invalid("entry is on a different ZIP disk"));
        }
        let data = &apk[..cd];
        let lh = window(data, local, 30)?;
        if &lh[..4] != b"PK\x03\x04" || le16(lh, 8) != method || le16(lh, 6) & 0x41 != encrypted {
            return Err(invalid("inconsistent local ZIP header"));
        }
        let n = le16(lh, 26) as usize;
        let x = le16(lh, 28) as usize;
        if window(data, local + 30, n)? != name {
            return Err(invalid("local ZIP name mismatch"));
        }
        let payload = (local + 30 + n)
            .checked_add(x)
            .ok_or_else(|| invalid("ZIP offset overflow"))?;
        window(data, payload, clen)?;
        if clen != 0 {
            entries.push(Entry {
                range: payload..payload + clen,
                expanded,
                stored,
                kind,
            });
        }
    }
    entries.sort_unstable_by_key(|e| e.range.start);
    entries.dedup_by(|a, b| a.range == b.range && a.expanded == b.expanded && a.stored == b.stored);
    if entries
        .windows(2)
        .any(|p| p[0].range.end > p[1].range.start)
    {
        return Err(invalid("overlapping ZIP entries"));
    }
    Ok(entries)
}

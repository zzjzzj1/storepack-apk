//! One Zstd frame for a large DEX or SO. Its uncompressed contents are a sequence
//! of bounded replay records. A record never contains a nested Zstd frame.
use super::{Buffer, Info, PREDICTED, STRUCTURED};
use crate::bytes::{invalid, Cursor, Result};
use crate::stored;
use std::io::{Read, Write};

pub(crate) const WINDOW_LOG: u32 = 23;
const WORK: usize = 16 << 20;
pub(super) const RESERVATION: usize = WORK + (1 << WINDOW_LOG) + stored::IO_BYTES;
const RECORD: usize = 17;

pub(crate) fn fits(info: Info) -> bool {
    (match info.mode {
        0 => {
            info.output != 0 && info.output == info.plan && info.plain == 0 && info.corrections == 0
        }
        STRUCTURED => info.plain == 0 && info.corrections == 0 && info.fits_structured(),
        PREDICTED => info.fits_structured(),
        _ => false,
    }) && info.memory() <= WORK
}

pub(crate) fn append(dst: &mut Vec<u8>, info: Info, data: &[u8]) -> Result<()> {
    if info.plan != data.len() || !fits(info) {
        return Err(invalid("invalid structured replay record"));
    }
    dst.push(info.mode);
    for n in [info.output, info.plan, info.plain, info.corrections] {
        dst.extend((n as u32).to_le_bytes());
    }
    dst.extend_from_slice(data);
    Ok(())
}

fn read_header(mut c: Cursor<'_>) -> Result<Info> {
    let info = Info {
        mode: c.byte()?,
        output: c.u32()? as usize,
        plan: c.u32()? as usize,
        plain: c.u32()? as usize,
        corrections: c.u32()? as usize,
        compressed: 0,
    };
    if !fits(info) {
        return Err(invalid("invalid structured replay lengths"));
    }
    Ok(info)
}

/// Server-only. Keep the original record boundaries, including raw records.
/// Only one additional whole-entry plan has to be live at any time.
pub(crate) fn map_records(
    records: &[u8],
    mut transform: impl FnMut(&[u8], usize) -> Result<Option<Vec<u8>>>,
) -> Result<Option<Vec<u8>>> {
    let mut input = Cursor(records);
    let mut out = Vec::new();
    let mut changed = false;
    while !input.0.is_empty() {
        let info = read_header(Cursor(input.take(RECORD)?))?;
        let body = input.take(info.plan)?;
        if info.mode != 0 {
            if let Some(alt) = transform(body, info.corrections)? {
                let new = Info {
                    plan: alt.len(),
                    ..info
                };
                if fits(new) {
                    append(&mut out, new, &alt)?;
                    changed = true;
                    continue;
                }
            }
        }
        append(&mut out, info, body)?;
    }
    Ok(changed.then_some(out))
}

pub(super) fn restore(
    packet: Info,
    source: &mut impl Read,
    destination: &mut impl Write,
) -> Result<()> {
    stored::with_decoder(
        source,
        packet.plan,
        packet.compressed,
        WINDOW_LOG,
        |reader| {
            let mut output = packet.output;
            let mut plan = packet.plan;
            while output != 0 {
                if plan < RECORD {
                    return Err(invalid("short structured record header"));
                }
                let mut header = [0; RECORD];
                reader.read_exact(&mut header)?;
                plan -= RECORD;
                let info = read_header(Cursor(&header))?;
                if info.output > output || info.plan > plan {
                    return Err(invalid("invalid structured replay lengths"));
                }
                let mut body = Buffer::new(info.plan)?;
                reader.read_exact(&mut body)?;
                destination.write_all(&info.replay_owned(body)?)?;
                plan -= info.plan;
                output -= info.output;
            }
            if plan != 0 {
                return Err(invalid("unused structured records"));
            }
            Ok(())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_replace_structured_records_within_their_work_budget() {
        let record = Info {
            mode: STRUCTURED,
            output: 2,
            plan: 2,
            compressed: 0,
            plain: 0,
            corrections: 0,
        };
        let mut records = Vec::new();
        append(&mut records, Info { mode: 0, ..record }, b"ab").unwrap();
        append(&mut records, record, b"cd").unwrap();
        append(&mut records, record, b"ef").unwrap();
        let updated = map_records(&records, |bytes, corrections| {
            assert_eq!(corrections, 0);
            match bytes {
                b"cd" => Ok(Some(vec![0; WORK])),
                b"ef" => Ok(Some(b"xyz".to_vec())),
                _ => panic!("raw bytes must stay untouched"),
            }
        })
        .unwrap()
        .unwrap();
        let at = 2 * (RECORD + 2);
        assert_eq!(updated[..at], records[..at]);
        assert_eq!(read_header(Cursor(&updated[at..])).unwrap().plan, 3);
        assert_eq!(&updated[at + RECORD..], b"xyz");
        assert!(map_records(&records, |_, _| Ok(None)).unwrap().is_none());
        assert!(map_records(&records[..records.len() - 1], |_, _| Ok(None)).is_err());
    }
}

//! O3 record encoding and validation. Only predictions use the long header.
use super::{records::DECODER_OVERHEAD, Info, PREDICTED};
use crate::bytes::{invalid, Result};
use std::io::Read;

pub(crate) const WINDOW_LOG: u32 = 25;
// Size the per-restore default for four maximum-size records plus one decoder.
// Changing the worker count alone must not increase the client's budget.
pub(super) const DEFAULT_BUDGET: usize =
    (1 << WINDOW_LOG) + DECODER_OVERHEAD + 4 * crate::MIN_BUFFER_BUDGET;
const BASE: usize = 9;
const EXTRA: usize = 8;
pub(crate) const MAX_HEADER: usize = BASE + EXTRA;

pub(crate) fn append(dst: &mut Vec<u8>, info: Info, body: &[u8]) -> Result<()> {
    info.validate_record(info.output)?;
    if info.plan != body.len() {
        return Err(invalid("incorrect O3 plan length"));
    }
    dst.push(info.mode);
    for n in [info.output, info.plan] {
        dst.extend_from_slice(&(n as u32).to_le_bytes());
    }
    if info.mode == PREDICTED {
        for n in [info.plain, info.corrections] {
            dst.extend_from_slice(&(n as u32).to_le_bytes());
        }
    }
    dst.extend_from_slice(body);
    Ok(())
}

pub(super) fn read_header(reader: &mut dyn Read, plan: &mut usize, output: usize) -> Result<Info> {
    let mut h = [0; MAX_HEADER];
    if *plan < BASE {
        return Err(invalid("short O3 record header"));
    }
    reader.read_exact(&mut h[..BASE])?;
    *plan -= BASE;
    if h[0] == PREDICTED {
        if *plan < EXTRA {
            return Err(invalid("short O3 prediction header"));
        }
        reader.read_exact(&mut h[BASE..])?;
        *plan -= EXTRA;
    }
    let n = |i| u32::from_le_bytes(h[i..i + 4].try_into().unwrap()) as usize;
    let info = Info {
        mode: h[0],
        output: n(1),
        plan: n(5),
        compressed: 0,
        plain: n(9),
        corrections: n(13),
    };
    info.validate_record(output)?;
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bytes::var, deflate::predict, packet, Codec};
    use flate2::{write::DeflateEncoder, Compression};
    use std::io::Write;

    #[test]
    fn automatic_budget_leaves_four_record_slots_after_the_largest_window() {
        for threads in [1, 4, 8] {
            let codec = Codec::new(threads).unwrap();
            let mut policy = codec.stream_budget;
            let total = policy.for_mode(packet::GROUPED);
            assert_eq!(total, 133 << 20);
            let available = total - (1 << WINDOW_LOG) - DECODER_OVERHEAD;
            assert_eq!(available, 4 * crate::MIN_BUFFER_BUDGET);
            assert_eq!(policy.for_mode(packet::GROUPED), total);
            let mut fresh = codec.stream_budget;
            assert_eq!(fresh.for_mode(0), 40 << 20);
            assert_eq!(fresh.for_mode(packet::STRUCTURED), 100 << 20);
        }
        for mib in [25, 58, 100, 132, 133, 160] {
            let mut fixed = packet::Budget::Fixed(mib << 20);
            assert_eq!(fixed.for_mode(packet::GROUPED), mib << 20);
        }
    }

    #[test]
    fn both_profiles_in_one_group_but_only_fast_in_an_o2_frame() {
        let plain = b"independent matching and correction streams".repeat(2000);
        let mut z = DeflateEncoder::new(Vec::new(), Compression::new(6));
        z.write_all(&plain).unwrap();
        let raw = z.finish().unwrap();
        let (_, pieces) =
            predict::expand::<true>(&raw, plain.len() as u64, packet::MAX_PLAIN).unwrap();
        assert_eq!(pieces.len(), 1);
        let piece = pieces.into_iter().next().unwrap();
        let mut plans = Vec::new();
        let mut z = zstd::bulk::Compressor::new(3).unwrap();
        z.include_checksum(true).unwrap();
        let codec = Codec::new(4).unwrap();
        for (idx, mut body) in [piece.corrections, piece.context].into_iter().enumerate() {
            let corrections = body.len();
            body.push(crate::structured::SCHEMA);
            body.push(0); // A single unfiltered plaintext span.
            var(&mut body, plain.len() as u32);
            body.extend_from_slice(&plain);
            let mut info = Info {
                mode: PREDICTED,
                output: raw.len(),
                plan: body.len(),
                compressed: 0,
                plain: plain.len(),
                corrections,
            };
            append(&mut plans, info, &body).unwrap();

            // The same tag cannot be smuggled into an ordinary O2 packet.
            let frame = z.compress(&body).unwrap();
            info.compressed = frame.len();
            let mut wire = Vec::new();
            packet::write_header(&mut wire, raw.len() as u64).unwrap();
            info.write(&mut wire);
            wire.extend(frame);
            if idx == 0 {
                assert_eq!(codec.restore(&wire, raw.len()).unwrap(), raw);
            } else {
                assert!(codec.restore(&wire, raw.len()).is_err());
                assert!(codec
                    .restore_stream(&wire[..], std::io::sink(), raw.len())
                    .is_err());
            }

            // Mode 71 uses the same worker queue as O3, but still accepts
            // only the fast profile. Exercise the worker after a raw prefix.
            let mut records = Vec::new();
            packet::streamed::append(
                &mut records,
                Info {
                    mode: 0,
                    output: 1,
                    plan: 1,
                    compressed: 0,
                    plain: 0,
                    corrections: 0,
                },
                b"x",
            )
            .unwrap();
            info.compressed = 0;
            packet::streamed::append(&mut records, info, &body).unwrap();
            let frame = z.compress(&records).unwrap();
            let size = 1 + raw.len();
            let mut wire = Vec::new();
            packet::write_header(&mut wire, size as u64).unwrap();
            Info {
                mode: packet::STREAMED,
                output: size,
                plan: records.len(),
                compressed: frame.len(),
                plain: 0,
                corrections: 0,
            }
            .write(&mut wire);
            wire.extend(frame);
            let mut output = Vec::new();
            let result = codec.restore_stream(&wire[..], &mut output, size);
            if idx == 0 {
                assert_eq!(result.unwrap(), size);
                assert_eq!(&output[1..], raw);
            } else {
                assert!(result.is_err());
                assert_eq!(output, b"x");
            }
            #[cfg(unix)]
            {
                let mut source = tempfile::tempfile().unwrap();
                source.write_all(&wire).unwrap();
                let dest = tempfile::tempfile().unwrap();
                assert_eq!(codec.restore_file(&source, &dest, size).is_ok(), idx == 0);
            }
        }
        let expected = raw.repeat(2);
        let frame = z.compress(&plans).unwrap();
        let mut wire = Vec::new();
        packet::write_header(&mut wire, expected.len() as u64).unwrap();
        Info {
            mode: packet::GROUPED,
            output: expected.len(),
            plan: plans.len(),
            compressed: frame.len(),
            plain: 0,
            corrections: 0,
        }
        .write(&mut wire);
        wire.extend(frame);
        let mut out = Vec::new();
        codec
            .restore_stream(&wire[..], &mut out, expected.len())
            .unwrap();
        assert_eq!(out, expected);
    }
}

use crate::bytes::{invalid, Cursor, Result};
use crate::deflate::{self, Readers};
use crate::tokens::{Distances, Filters, Literals, Sequences};

pub(crate) const FIELDS: usize = 7;
pub(crate) const TABLE_BYTES: usize = (FIELDS - 1) * 4;

pub(crate) fn replay_plan(plan: &[u8], mut output: &mut [u8], f: Filters) -> Result<()> {
    let mut r = Cursor(plan);
    let mut sizes = [0; FIELDS - 1];
    for n in &mut sizes {
        *n = r.u32()? as usize;
    }
    let mut fields: [&[u8]; FIELDS] = Default::default();
    for (slot, size) in fields.iter_mut().zip(sizes) {
        *slot = r.take(size)?;
    }
    fields[FIELDS - 1] = r.0;
    let [records, raw, headers, runs, lengths, distances, literals] = fields;
    let mut records = Cursor(records);
    let mut raw = Cursor(raw);
    let mut c = Readers {
        headers: Cursor(headers),
        sequences: Sequences::new(runs, lengths, f.sequences)?,
        distances: Distances::new(distances, f.distances)?,
        literals: Literals::new(literals, f.literal_bits)?,
    };
    while !records.0.is_empty() {
        let record = records.var()?;
        let n = (record >> 2) as usize;
        let kind = record & 3;
        if n == 0 {
            return Err(invalid("zero-length record"));
        }
        let (dst, tail) = output
            .split_at_mut_checked(n)
            .ok_or_else(|| invalid("record exceeds output"))?;
        if kind == 0 {
            dst.copy_from_slice(raw.take(n)?);
        } else {
            let (blocks, prefix) = if kind >= 2 {
                (Some(records.var()?), records.byte()?)
            } else {
                (None, 1)
            };
            let phase = if kind == 3 && f.literal_bits != 0 {
                records.byte()?
            } else {
                0
            };
            if phase > 7 {
                return Err(invalid("invalid literal phase"));
            }
            deflate::replay(&mut c, dst, blocks, prefix, kind == 3, phase)?;
        }
        output = tail;
    }
    if !output.is_empty()
        || !raw.0.is_empty()
        || !c.headers.0.is_empty()
        || !c.sequences.empty()
        || !c.distances.empty()
        || !c.literals.empty()
    {
        return Err(invalid("unconsumed columns or incomplete output"));
    }
    Ok(())
}

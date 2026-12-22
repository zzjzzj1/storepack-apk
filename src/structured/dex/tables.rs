//! Fixed 32-bit fields from the DEX id and class definition tables.
//! Both directions use the same schema. Rotating a word offset is a lossless
//! division by four on aligned values and preserves unusual low bits too.
use super::*;

#[derive(Clone, Copy)]
enum Field {
    Unsigned,
    Step,
    SignedStep,
    SmallId,
    NullableId,
    Offset,
    WordOffset,
}

fn schema(tag: u8) -> Result<&'static [Field]> {
    use Field::*;
    match tag {
        STRING_ID | TYPE_ID => Ok(&[Step]),
        PROTO => Ok(&[SmallId, Step, WordOffset]),
        // class, access, superclass, interfaces, source, annotations, data, values
        CLASS => Ok(&[
            SignedStep, Unsigned, SmallId, WordOffset, NullableId, WordOffset, Offset, Offset,
        ]),
        _ => Err(invalid("unknown DEX fixed table")),
    }
}

pub(super) fn encode_table(tag: u8, data: &[u8]) -> Result<Vec<u8>> {
    let fields = schema(tag)?;
    let mut cols: [Vec<u8>; 8] = Default::default();
    let mut last = [0u32; 8];
    for row in data.chunks_exact(fields.len() * 4) {
        for (i, field) in fields.iter().enumerate() {
            let v = dword(row, i * 4)?;
            let out = &mut cols[i];
            match field {
                Field::Unsigned => var(out, v),
                Field::Step | Field::SignedStep => {
                    let step = v.wrapping_sub(last[i]);
                    var(
                        out,
                        if matches!(field, Field::Step) {
                            step
                        } else {
                            zigzag(step)
                        },
                    );
                    last[i] = v;
                }
                Field::SmallId => compact(out, v),
                Field::NullableId => var(out, v.wrapping_add(1)),
                Field::Offset => delta(out, &mut last[i], v),
                Field::WordOffset => delta(out, &mut last[i], v.rotate_right(2)),
            }
        }
    }
    Ok(join(&cols))
}

pub(super) fn restore_table(tag: u8, src: &[u8], dst: &mut [u8]) -> Result<()> {
    let fields = schema(tag)?;
    let mut cols = columns::<8>(src)?;
    let mut last = [0u32; 8];
    let width = fields.len() * 4;
    if !dst.len().is_multiple_of(width) {
        return Err(invalid("DEX table size mismatch"));
    }
    for row in dst.chunks_exact_mut(width) {
        for (i, field) in fields.iter().enumerate() {
            let c = &mut cols[i];
            let v = match field {
                Field::Unsigned => c.var()?,
                Field::Step | Field::SignedStep => {
                    let step = c.var()?;
                    last[i] = last[i].wrapping_add(if matches!(field, Field::Step) {
                        step
                    } else {
                        unzigzag(step)
                    });
                    last[i]
                }
                Field::SmallId => read_compact(c)?,
                Field::NullableId => c.var()?.wrapping_sub(1),
                Field::Offset => undelta(c, &mut last[i])?,
                Field::WordOffset => undelta(c, &mut last[i])?.rotate_left(2),
            };
            row[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    finish(&cols)
}

// Field and method ids are sorted by owner and then by name. A group header
// contains its length minus one, and a low bit for a nonconsecutive owner.
// The first name is absolute, later names are gaps from the preceding name.
pub(super) fn encode_refs(src: &[u8]) -> Result<Vec<u8>> {
    let [mut owners, mut groups, mut ty, mut heads, mut names] =
        std::array::from_fn(|_| Vec::new());
    let mut previous = u16::MAX;
    for rows in src.as_chunks::<8>().0.chunk_by(|a, b| a[..2] == b[..2]) {
        let owner = word(&rows[0], 0)?;
        let skipped = owner.wrapping_sub(previous.wrapping_add(1));
        var(
            &mut groups,
            ((rows.len() - 1) as u32) << 1 | u32::from(skipped != 0),
        );
        if skipped != 0 {
            var(&mut owners, u32::from(skipped));
        }
        previous = owner;
        let mut last = 0;
        for (i, row) in rows.iter().enumerate() {
            ty.extend_from_slice(&row[2..4]);
            let name = dword(row, 4)?;
            if i == 0 {
                compact(&mut heads, name);
            } else {
                var(&mut names, name.wrapping_sub(last));
            }
            last = name;
        }
    }
    Ok(join(&[owners, groups, ty, heads, names]))
}

pub(super) fn restore_refs(src: &[u8], dst: &mut [u8]) -> Result<()> {
    let [mut owners, mut groups, mut ty, mut heads, mut names] = columns(src)?;
    let (mut rows, rest) = dst.as_chunks_mut::<8>();
    if !rest.is_empty() {
        return Err(invalid("bad DEX member table"));
    }
    let mut owner = u16::MAX;
    while !rows.is_empty() {
        let head = groups.var()?;
        owner = owner.wrapping_add(1);
        if head & 1 != 0 {
            owner = owner.wrapping_add(narrow(owners.var()?)?);
        }
        let (group, remaining) = rows
            .split_at_mut_checked((head >> 1) as usize + 1)
            .ok_or_else(|| invalid("bad DEX owner group"))?;
        rows = remaining;
        let mut name = read_compact(&mut heads)?;
        for (i, row) in group.iter_mut().enumerate() {
            if i != 0 {
                name = name.wrapping_add(names.var()?);
            }
            row[..2].copy_from_slice(&owner.to_le_bytes());
            row[2..4].copy_from_slice(ty.take(2)?);
            row[4..].copy_from_slice(&name.to_le_bytes());
        }
    }
    finish(&[owners, groups, ty, heads, names])
}

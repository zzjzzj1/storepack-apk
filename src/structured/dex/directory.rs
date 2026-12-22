//! Code and class data share a record-local directory. Each method uses
//! its declaring class and the most recent identifiers
//! consumed from the type, field and method columns. Reset at every code_item.
//! See docs/structured-transforms.md for the field mapping and references.
use super::{
    columns, finish, join, narrow, read16, restore_code, Section, Sink, FREF, MREF, N, TYPE,
};
use crate::bytes::{invalid, var, Cursor, Result};
use crate::structured::{dword, unzigzag, view, word, zigzag};

const LIMIT: usize = 1 << 16;
// Valid code positions fit in a single 12 MiB record. A resolved slot stores
// the declaring class instead of the offset. A shared body is indexed once.
const ASSIGNED: u32 = 1 << 31;
pub(super) const SCRATCH: usize = 2 * LIMIT * size_of::<u32>();

fn workspace(len: usize) -> Result<Vec<u32>> {
    let mut data = Vec::new();
    data.try_reserve_exact(len)
        .map_err(|_| std::io::ErrorKind::OutOfMemory)?;
    data.resize(len, 0);
    Ok(data)
}

pub(super) struct Directory<'a> {
    fields: &'a [u8],
    methods: &'a [u8],
    protos: &'a [u8],
    classes: &'a [u8],
    // First index of each contiguous group in field_ids and method_ids.
    starts: Vec<u32>,
    slots: Vec<u32>,
}

impl<'a> Directory<'a> {
    fn new(front: &'a [u8], count: usize) -> Result<Self> {
        if count == 0 || count > LIMIT {
            return Err(invalid("bad DEX code directory size"));
        }
        let table = |p, width| -> Result<&'a [u8]> {
            let n = dword(front, p)? as usize;
            if n > LIMIT {
                return Err(invalid("DEX index exceeds a 16-bit reference"));
            }
            view(front, dword(front, p + 4)? as usize, n * width)
        };
        let fields = table(80, 8)?;
        let methods = table(88, 8)?;
        let mut starts = workspace(LIMIT)?;
        for (shift, data) in [(0, fields), (16, methods)] {
            let mut last = None;
            for (id, row) in data.as_chunks::<8>().0.iter().enumerate() {
                let ty = u16::from_le_bytes([row[0], row[1]]);
                if last.is_some_and(|prev| prev > ty) {
                    return Err(invalid("unsorted DEX member owners"));
                }
                if last != Some(ty) {
                    starts[ty as usize] |= (id as u32) << shift;
                    last = Some(ty);
                }
            }
        }
        Ok(Self {
            fields,
            methods,
            protos: table(72, 12)?,
            classes: table(96, 32)?,
            starts,
            slots: workspace(count)?,
        })
    }

    fn declarations(&self) -> impl Iterator<Item = (u32, u32)> + 'a {
        self.classes.as_chunks::<32>().0.iter().filter_map(|row| {
            let offset = u32::from_le_bytes(row[24..28].try_into().unwrap());
            (offset != 0).then(|| (offset, u32::from_le_bytes(row[..4].try_into().unwrap())))
        })
    }

    #[inline]
    fn base(&self, lane: usize, owner: u16) -> u16 {
        let starts = self.starts[owner as usize];
        if lane == FREF {
            starts as u16
        } else {
            (starts >> 16) as u16
        }
    }

    fn begin(&self, index: usize) -> Result<Recent> {
        let &slot = self
            .slots
            .get(index)
            .ok_or_else(|| invalid("unlisted DEX code"))?;
        Ok(Recent {
            caller: (slot & ASSIGNED != 0).then_some(slot as u16),
            ..Recent::default()
        })
    }
}

// Positions in the reference stream reset at each code_item. Only a
// selected anchor reads metadata on the client. All 16-bit ids are usable.
#[derive(Default)]
pub(super) struct Recent {
    caller: Option<u16>,
    ty: Option<u16>,
    field: Option<u16>,
    method: Option<u16>,
}

impl Recent {
    #[inline]
    pub(super) fn new(dir: Option<&Directory<'_>>, index: usize) -> Result<Self> {
        match dir {
            Some(d) => d.begin(index),
            None => Ok(Self::default()),
        }
    }

    #[inline(always)]
    fn anchor(&self, dir: &Directory<'_>, which: u8) -> Option<u16> {
        let row = |data: &[u8], id: u16, field: usize| {
            let start = id as usize * 8 + field;
            Some(u16::from_le_bytes(*data.get(start..)?.first_chunk()?))
        };
        match which {
            0 => self.caller,
            1 => self.ty,
            2 => row(dir.fields, self.field?, 2),
            3 => {
                let proto = row(dir.methods, self.method?, 2)?;
                let ty = dir.protos.get(proto as usize * 12 + 4..)?.first_chunk()?;
                u32::from_le_bytes(*ty).try_into().ok()
            }
            4 => row(dir.fields, self.field?, 0),
            5 => row(dir.methods, self.method?, 0),
            _ => None,
        }
    }

    #[inline(always)]
    pub(super) fn observe(&mut self, lane: usize, value: u16) {
        match lane {
            TYPE => self.ty = Some(value),
            FREF => self.field = Some(value),
            MREF => self.method = Some(value),
            _ => {}
        }
    }

    pub(super) fn emit(&self, dir: &Directory<'_>, lane: usize, id: u16, out: &mut Vec<u8>) {
        let table = if lane == FREF {
            dir.fields
        } else {
            dir.methods
        };
        if let Ok(owner) = word(table, id as usize * 8) {
            let rank = id - dir.base(lane, owner);
            if rank < 32 {
                let sources = if lane == FREF {
                    FIELD_SOURCES
                } else {
                    METHOD_SOURCES
                };
                for source in 0..sources {
                    if self.anchor(dir, source) == Some(owner) {
                        out.push((source << 5) | rank as u8);
                        return;
                    }
                }
            }
        }
        out.push(LITERAL);
        out.extend(id.to_le_bytes());
    }

    #[inline(always)]
    pub(super) fn read(
        &self,
        dir: &Directory<'_>,
        lane: usize,
        input: &mut Cursor<'_>,
        labels: &[[u8; 2]],
    ) -> Result<u16> {
        let symbol = input.byte()?;
        if symbol == LITERAL {
            return read16(input);
        }
        let source = symbol >> 5;
        let sources = if lane == FREF {
            FIELD_SOURCES
        } else {
            METHOD_SOURCES
        };
        if source >= sources {
            let i = (LITERAL - 1 - symbol) as usize;
            let id = labels
                .get(i)
                .ok_or_else(|| invalid("unlisted DEX member id"))?;
            return Ok(u16::from_le_bytes(*id));
        }
        let rank = u16::from(symbol & 31);
        let owner = self
            .anchor(dir, source)
            .ok_or_else(|| invalid("missing DEX member anchor"))?;
        let id = dir
            .base(lane, owner)
            .checked_add(rank)
            .ok_or_else(|| invalid("DEX member rank overflow"))?;
        let table = if lane == FREF {
            dir.fields
        } else {
            dir.methods
        };
        if word(table, id as usize * 8)? != owner {
            return Err(invalid("DEX member outside group"));
        }
        Ok(id)
    }
}

// Each of the four field and five invocation columns has one byte per
// reference, followed by a u16 only for a literal. Source/rank pairs grow
// upwards, frequent absolute identifiers grow downwards from 0xfe.
const FIELD_SOURCES: u8 = 6;
const METHOD_SOURCES: u8 = 4;
const LITERAL: u8 = 0xff;
const COLUMNS: usize = N - FREF;

fn capacity(index: usize) -> usize {
    let sources = if index < 4 {
        FIELD_SOURCES
    } else {
        METHOD_SOURCES
    };
    usize::from(LITERAL - (sources << 5))
}

pub(super) fn label_members(cols: &mut [Vec<u8>; N]) -> Result<()> {
    let mut counts = vec![0u32; LIMIT];
    let mut labels = vec![LITERAL; LIMIT];
    for (index, col) in cols[FREF..].iter_mut().enumerate() {
        let mut ids = Vec::new();
        let mut c = Cursor(col);
        while !c.0.is_empty() {
            if c.byte()? == LITERAL {
                let id = read16(&mut c)?;
                if counts[id as usize] == 0 {
                    ids.push(id);
                }
                counts[id as usize] += 1;
            }
        }
        let mut out = Vec::with_capacity(col.len() + 1);
        let count = super::references::popular(&counts, &mut ids, capacity(index));
        out.push(count as u8);
        for (at, &id) in ids[..count].iter().enumerate() {
            labels[id as usize] = LITERAL - 1 - at as u8;
            out.extend(id.to_le_bytes());
        }
        let mut c = Cursor(col);
        while !c.0.is_empty() {
            let symbol = c.byte()?;
            if symbol == LITERAL {
                let id = read16(&mut c)?;
                let label = labels[id as usize];
                out.push(label);
                if label == LITERAL {
                    out.extend(id.to_le_bytes());
                }
            } else {
                out.push(symbol);
            }
        }
        for id in ids {
            counts[id as usize] = 0;
            labels[id as usize] = LITERAL;
        }
        *col = out;
    }
    Ok(())
}

pub(super) fn member_tables<'a>(cols: &mut [Cursor<'a>; N]) -> Result<[&'a [[u8; 2]]; COLUMNS]> {
    let mut tables: [&[[u8; 2]]; COLUMNS] = [&[]; COLUMNS];
    for (i, col) in cols[FREF..].iter_mut().enumerate() {
        let count = col.byte()? as usize;
        if count > capacity(i) {
            return Err(invalid("oversized DEX member table"));
        }
        tables[i] = col.take(count * 2)?.as_chunks::<2>().0;
    }
    Ok(tables)
}

// Packed counts and spills, four id lanes, four access-flag lanes and a
// directory of code offsets. Sorted class_defs may have empty classes.
const DECL_IDS: usize = 2;
const FLAGS: usize = DECL_IDS + 4;
const LOCATIONS: usize = FLAGS + 4;
const COLS: usize = LOCATIONS + 1;
pub(super) fn encode<'a>(
    data: &'a [u8],
    code: &Section,
    members: &Section,
) -> Result<(Directory<'a>, Vec<u8>)> {
    let mut dir = Directory::new(
        &data[..code.range.start.min(members.range.start)],
        code.ends.len() - 1,
    )?;
    let mut classes = dir.declarations();
    let mut cols: [Vec<u8>; COLS] = Default::default();
    let mut prev = 0u32;
    for pair in members.ends.windows(2) {
        let (offset, owner) = classes
            .next()
            .ok_or_else(|| invalid("missing class declaration"))?;
        if offset as usize != pair[0] {
            return Err(invalid("unordered class data"));
        }
        let ty = narrow(owner)?;
        let mut c = Cursor(&data[pair[0]..pair[1]]);
        let counts = [c.var()?, c.var()?, c.var()?, c.var()?];
        super::pack_counts(&mut cols, counts);
        for (k, n) in counts.into_iter().enumerate() {
            let mut origin = u32::from(dir.base(FREF + k / 2, ty));
            for _ in 0..n {
                var(&mut cols[DECL_IDS + k], c.var()?.wrapping_sub(origin));
                origin = 0;
                var(&mut cols[FLAGS + k], c.var()?);
                if k >= 2 {
                    let at = c.var()?;
                    let col = &mut cols[LOCATIONS];
                    if at == 0 {
                        col.push(0);
                        continue;
                    }
                    let pos = code.ends[..dir.slots.len()].binary_search(&(at as usize));
                    if let Ok(slot) = pos {
                        if dir.slots[slot] == 0 {
                            dir.slots[slot] = ASSIGNED | owner;
                            var(col, 2 + zigzag((slot as u32).wrapping_sub(prev)));
                            prev = slot as u32;
                            continue;
                        }
                    }
                    // Unusual offsets and repeated references to an existing
                    // code item are kept verbatim. The first caller wins.
                    col.push(1);
                    var(col, at);
                }
            }
        }
        finish(&[c])?;
    }
    if classes.next().is_some() {
        return Err(invalid("incomplete class data"));
    }
    Ok((dir, join(&cols)))
}

// Rebuild a record-local ordinal -> byte position index from the size
// columns alone, before reading any instruction operands.
fn index_code(body: &[u8], start: usize, len: usize, dir: &mut Directory<'_>) -> Result<()> {
    let mut c = columns::<N>(body)?;
    let mut pos = 0;
    for slot in &mut dir.slots {
        *slot = (start + pos) as u32;
        let words = c[5].var()? as usize;
        let tries = super::size_field(read16(&mut c[0])?, &mut c[3])? as usize;
        let tail = c[7].var()? as usize;
        if words > len / 2 || tail > len {
            return Err(invalid("bad DEX method span"));
        }
        pos += 16 + words * 2 + tries * 8 + tail;
        if tries != 0 {
            pos += 2 * (words & 1)
        }
        if pos > len {
            return Err(invalid("DEX code directory overflow"));
        }
    }
    if pos != len {
        return Err(invalid("incomplete DEX code directory"));
    }
    finish(&[c[0], c[3], c[5], c[7]])
}

pub(in crate::structured) struct Span<'a, 'b> {
    pub pos: usize,
    pub body: &'a [u8],
    pub dst: &'b mut [u8],
}

pub(in crate::structured) fn restore(
    front: &[u8],
    code: Span<'_, '_>,
    members: Span<'_, '_>,
) -> Result<()> {
    let mut c = Cursor(code.body);
    let count = c.var()? as usize;
    if count > code.dst.len() / 16 {
        return Err(invalid("oversized DEX code index"));
    }
    let mut dir = Directory::new(front, count)?;
    index_code(c.0, code.pos, code.dst.len(), &mut dir)?;
    let mut cols = columns::<COLS>(members.body)?;
    let mut previous = 0u32;
    let mut out = Sink {
        data: members.dst,
        pos: 0,
    };
    for (offset, owner) in dir.declarations() {
        if offset as usize != members.pos + out.pos {
            return Err(invalid("invalid class data position"));
        }
        let ty = narrow(owner)?;
        let counts = super::unpack_counts::<4>(&mut cols)?;
        for v in counts {
            out.leb(v)?;
        }
        for (k, n) in counts.into_iter().enumerate() {
            let mut origin = u32::from(dir.base(FREF + k / 2, ty));
            for _ in 0..n {
                out.leb(cols[DECL_IDS + k].var()?.wrapping_add(origin))?;
                origin = 0;
                out.leb(cols[FLAGS + k].var()?)?;
                if k >= 2 {
                    let at = match cols[LOCATIONS].var()? {
                        0 => 0,
                        1 => cols[LOCATIONS].var()?,
                        x => {
                            previous = previous.wrapping_add(unzigzag(x - 2));
                            let v = dir
                                .slots
                                .get_mut(previous as usize)
                                .ok_or_else(|| invalid("invalid DEX method rank"))?;
                            if *v & ASSIGNED != 0 {
                                return Err(invalid("duplicate DEX method rank"));
                            }
                            std::mem::replace(v, ASSIGNED | owner)
                        }
                    };
                    out.leb(at)?;
                }
            }
        }
    }
    finish(&cols)?;
    out.finish()?;
    restore_code(c.0, code.dst, Some(&dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_anchor_resolves_from_stream_history_and_resets() {
        // Type ids 1..6 have disjoint groups of 32 members. A reference to
        // field 128 yields type 3. Method 160 returns type 4 via proto 0.
        let mut fields = vec![0u8; 192 * 8];
        for i in 0..192 {
            fields[i * 8] = (1 + i / 32) as u8;
        }
        let methods = fields.clone();
        fields[128 * 8 + 2] = 3;
        let mut proto = [0; 12];
        proto[4] = 4;
        let mut starts = vec![0u32; LIMIT];
        for (i, start) in starts[1..=6].iter_mut().enumerate() {
            let base = (i * 32) as u32;
            *start = base | (base << 16);
        }
        let dir = Directory {
            fields: &fields,
            methods: &methods,
            protos: &proto,
            classes: &[],
            starts,
            slots: vec![ASSIGNED | 1, 13],
        };
        let mut recent = dir.begin(0).unwrap();
        recent.observe(TYPE, 2);
        recent.observe(FREF, 128);
        recent.observe(MREF, 160);
        for (lane, limit) in [(FREF, 6), (MREF, 4)] {
            for id in 0u16..192 {
                let mut buf = Vec::new();
                recent.emit(&dir, lane, id, &mut buf);
                if id < limit * 32 {
                    assert_eq!(buf, [id as u8]);
                } else {
                    assert_eq!(buf, [LITERAL, id as u8, 0]);
                }
                let mut wire = Cursor(&buf);
                assert_eq!(recent.read(&dir, lane, &mut wire, &[]).unwrap(), id);
                assert!(wire.0.is_empty());
            }
        }
        let cold = dir.begin(1).unwrap();
        for source in 0..FIELD_SOURCES {
            assert!(cold
                .read(&dir, FREF, &mut Cursor(&[source << 5]), &[])
                .is_err());
        }
        assert!(recent.read(&dir, MREF, &mut Cursor(&[0xfe]), &[]).is_err());
        assert!(recent
            .read(&dir, MREF, &mut Cursor(&[0xff, 1]), &[])
            .is_err());
    }

    #[test]
    fn full_tables_and_all_16_bit_ids_are_distinct_from_short_tags() {
        let mut fields = vec![0u8; LIMIT * 8];
        fields[(LIMIT - 1) * 8..][..2].copy_from_slice(&u16::MAX.to_le_bytes());
        let mut starts = vec![0; LIMIT];
        starts[LIMIT - 1] = u32::MAX;
        let dir = Directory {
            fields: &fields,
            methods: &fields,
            protos: &[],
            classes: &[],
            starts,
            slots: vec![ASSIGNED | 0xffff],
        };
        let recent = dir.begin(0).unwrap();
        for lane in [FREF, MREF] {
            assert_eq!(
                recent.read(&dir, lane, &mut Cursor(&[0]), &[]).unwrap(),
                u16::MAX
            );
            assert!(recent.read(&dir, lane, &mut Cursor(&[1]), &[]).is_err());
            assert!(recent.read(&dir, lane, &mut Cursor(&[31]), &[]).is_err());
        }
        let mut cols: [Vec<u8>; N] = Default::default();
        for col in &mut cols[FREF..] {
            for i in 0u16..=u16::MAX {
                for _ in 0..if i < 130 { 5 } else { 1 } {
                    col.push(LITERAL);
                    col.extend(i.to_le_bytes());
                }
            }
        }
        label_members(&mut cols).unwrap();
        let mut data = cols.each_ref().map(|col| Cursor(col));
        let tables = member_tables(&mut data).unwrap();
        for (i, table) in tables.into_iter().enumerate() {
            assert_eq!(table.len(), capacity(i));
            let lane = if i < 4 { FREF } else { MREF };
            let input = &mut data[FREF + i];
            for id in 0u16..=u16::MAX {
                for _ in 0..if id < 130 { 5 } else { 1 } {
                    assert_eq!(recent.read(&dir, lane, input, table).unwrap(), id);
                }
            }
            assert!(input.0.is_empty());
        }
        let mut malformed = [Cursor(&[0]); N];
        malformed[FREF] = Cursor(&[64]);
        assert!(member_tables(&mut malformed).is_err());
    }

    #[test]
    fn owner_and_code_index_bounds_are_checked() {
        let mut fields = [0; 16];
        fields[8] = 2;
        let dir = Directory {
            fields: &fields,
            methods: &[],
            protos: &[],
            classes: &[],
            starts: vec![0; LIMIT],
            slots: vec![ASSIGNED],
        };
        let recent = dir.begin(0).unwrap();
        assert!(recent.read(&dir, FREF, &mut Cursor(&[1]), &[]).is_err());
        assert!(dir.begin(1).is_err());
        assert!(Directory::new(&[0; 112], 0).is_err());
        assert!(Directory::new(&[0; 112], LIMIT + 1).is_err());
    }
}

//! Optional operand columns on the already normalized AArch64 instruction
//! stream. The opcode bits used to choose a column are never cleared.
use super::{read16, unzigzag, zigzag};
use crate::bytes::{invalid, var, Cursor, Result};
use crate::structured::{columns, finish, put_lanes};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Field {
    Cond,
    Compare,
    Test,
    Wide,
    Arithmetic,
    Memory,
    Other,
}

const COUNT: usize = Field::Other as usize;
const ALL: u8 = (1 << COUNT) - 1;

impl Field {
    const fn flag(self) -> u8 {
        1 << self as u8
    }

    // All discriminating bits except bit 4 of B.cond are in the top nine
    // bits. Look them up once per word, including the common no-op case.
    const fn classify(w: u32) -> Self {
        if w & 0xff00_0000 == 0x5400_0000 {
            Self::Cond
        } else if w & 0x7e00_0000 == 0x3400_0000 {
            Self::Compare
        } else if w & 0x7e00_0000 == 0x3600_0000 {
            Self::Test
        } else if w & 0x1f80_0000 == 0x1280_0000 && (w >> 29) & 3 != 1 {
            Self::Wide
        } else if w & 0x1f80_0000 == 0x1100_0000 {
            Self::Arithmetic
        } else if w & 0x3b00_0000 == 0x3900_0000 {
            Self::Memory
        } else {
            Self::Other
        }
    }

    const BY_PREFIX: [Field; 512] = {
        let mut t = [Field::Other; 512];
        let mut i = 0;
        while i < t.len() {
            t[i] = Field::classify((i as u32) << 23);
            i += 1;
        }
        t
    };

    #[inline]
    fn of(w: u32) -> Self {
        let field = Self::BY_PREFIX[(w >> 23) as usize];
        if field == Self::Cond && w & 0x10 != 0 {
            Self::Other
        } else {
            field
        }
    }

    // (shift, width, signed branch displacement)
    fn spec(self) -> (u32, u32, bool) {
        match self {
            Self::Cond | Self::Compare => (5, 19, true),
            Self::Test => (5, 14, true),
            Self::Wide => (5, 16, false),
            Self::Arithmetic | Self::Memory => (10, 12, false),
            Self::Other => unreachable!(),
        }
    }
}

const BRANCHES: u8 = Field::Cond.flag() | Field::Compare.flag() | Field::Test.flag();
// Evaluate the same choices for every ELF. A profile applies to the entire
// Zstd frame; the unmodified encoding is always a candidate as well.
pub(crate) const PROFILES: &[u8] = &[
    BRANCHES,
    BRANCHES | Field::Memory.flag(),
    ALL & !Field::Arithmetic.flag(),
    ALL,
];

pub(super) fn encode(src: &[u8], profile: u8) -> Result<Option<Vec<u8>>> {
    let [base, table, jumps, calls, pages, text] = columns(src)?;
    let mut code = text.0.to_vec();
    let mut fields: [Vec<u8>; COUNT] = std::array::from_fn(|_| Vec::new());
    let mut used = 0;
    for bytes in code.as_chunks_mut::<4>().0 {
        let w = u32::from_le_bytes(*bytes);
        let field = Field::of(w);
        if profile & field.flag() == 0 {
            continue;
        }
        let (shift, width, signed) = field.spec();
        let mask = (1u32 << width) - 1;
        let value = (w >> shift) & mask;
        *bytes = (w & !(mask << shift)).to_le_bytes();
        used |= field.flag();
        let dst = &mut fields[field as usize];
        if signed {
            let distance = ((value << (32 - width)) as i32) >> (32 - width);
            var(dst, zigzag(distance as u32));
        } else if field == Field::Wide {
            dst.extend((value as u16).to_le_bytes());
        } else {
            var(dst, value);
        }
    }
    if used == 0 {
        return Ok(None);
    }
    let mut out = vec![used];
    put_lanes(
        &mut out,
        &[base.0, table.0, jumps.0, calls.0, pages.0, &code],
    );
    for col in fields {
        if !col.is_empty() {
            put_lanes(&mut out, &[&col]);
        }
    }
    Ok(Some(out))
}

pub(super) struct Decoder<'a> {
    dispatch: [Field; 512],
    fields: [Cursor<'a>; COUNT],
}

impl<'a> Decoder<'a> {
    pub(super) fn open(enabled: u8, src: &mut Cursor<'a>) -> Result<Self> {
        if enabled == 0 || enabled & !ALL != 0 {
            return Err(invalid("invalid ARM64 operand mask"));
        }
        let mut fields = [Cursor(&[]); COUNT];
        for (index, col) in fields.iter_mut().enumerate() {
            if enabled & (1 << index) != 0 {
                let n = src.var()? as usize;
                if n == 0 {
                    return Err(invalid("empty ARM64 operand column"));
                }
                *col = Cursor(src.take(n)?);
            }
        }
        // The mask applies to the entire text span. Resolve it once, so
        // an instruction with a disabled field is a plain word at decode.
        let mut dispatch = Field::BY_PREFIX;
        for slot in &mut dispatch {
            if enabled & slot.flag() == 0 {
                *slot = Field::Other;
            }
        }
        Ok(Self { dispatch, fields })
    }

    #[inline(always)]
    pub(super) fn bits(&mut self, w: u32) -> Result<u32> {
        let field = self.dispatch[(w >> 23) as usize];
        if field == Field::Other || (field == Field::Cond && w & 0x10 != 0) {
            return Ok(0);
        }
        let src = &mut self.fields[field as usize];
        let (value, clear) = match field {
            Field::Arithmetic | Field::Memory => {
                let x = super::immediate(src)?;
                if x > 0xfff {
                    return Err(invalid("invalid ARM64 operand"));
                }
                (x << 10, 0xfff << 10)
            }
            Field::Wide => (u32::from(read16(src)?) << 5, 0xffff << 5),
            Field::Cond | Field::Compare | Field::Test => {
                let x = super::immediate(src)?;
                let mask = if field == Field::Test {
                    0x3fff
                } else {
                    0x7ffff
                };
                if x > mask {
                    return Err(invalid("invalid ARM64 branch"));
                }
                ((unzigzag(x) & mask) << 5, mask << 5)
            }
            Field::Other => return Ok(0),
        };
        if w & clear != 0 {
            return Err(invalid("invalid ARM64 operand"));
        }
        Ok(value)
    }

    pub(super) fn finish(self) -> Result<()> {
        finish(&self.fields)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structured::arm::{encode_text, restore_text};

    fn round_trip(words: &[u32]) {
        let data: Vec<_> = words.iter().copied().flat_map(u32::to_le_bytes).collect();
        let orig = encode_text(&data, 0xffff_fff0, &[]).unwrap();
        for &profile in PROFILES {
            let mut restored = vec![0; data.len()];
            let encoded = encode(&orig, profile).unwrap().unwrap();
            restore_text::<true>(&encoded, &mut restored).unwrap();
            assert_eq!(restored, data);
        }
    }

    #[test]
    fn all_masks_preserve_the_per_word_operand_decision() {
        for mask in 1..=ALL {
            let data = [1, 0].repeat(mask.count_ones() as usize);
            let mut reader = Decoder::open(mask, &mut Cursor(&data)).unwrap();
            for hi in 0..512 {
                for low in [0, 0x10] {
                    let word = (hi << 23) | low;
                    let field = Field::of(word);
                    let active = mask & field.flag() != 0;
                    // Empty columns must be read exactly for active fields.
                    reader.fields = [Cursor(&[]); COUNT];
                    assert_eq!(
                        reader.bits(word).is_err(),
                        active,
                        "mask {mask}, word {word:x}"
                    );
                    let slot = reader.dispatch[hi as usize];
                    if active {
                        assert_eq!(slot, field);
                    }
                }
            }
        }
    }

    #[test]
    fn all_opcode_prefixes_and_signed_boundaries() {
        let mut words = Vec::new();
        for prefix in 0..512u32 {
            for suffix in [0, 0x10, 0x007f_ffff, 0x007f_ffef] {
                let w = (prefix << 23) | suffix;
                let field = Field::of(w);
                if field != Field::Other {
                    let (shift, width, _) = field.spec();
                    let cleared = w & !(((1u32 << width) - 1) << shift);
                    assert_eq!(field, Field::of(cleared));
                }
                words.push(w);
            }
        }
        for (opcode, field) in [
            (0x5400_000b, Field::Cond),
            (0xb500_0003, Field::Compare),
            (0x3718_0002, Field::Test),
            (0xd280_0004, Field::Wide),
            (0xd100_03e0, Field::Arithmetic),
            (0xf940_0004, Field::Memory),
        ] {
            assert_eq!(Field::of(opcode), field);
            let (shift, width, _) = field.spec();
            let sign = 1 << (width - 1);
            for value in [0, 1, sign - 1, sign, 2 * sign - 1] {
                words.push(opcode | value << shift);
            }
        }
        assert_eq!(Field::of(0x5400_0010), Field::Other);
        assert_eq!(Field::of(0x9400_0123), Field::Other);
        assert_eq!(Field::of(0x1400_0123), Field::Other);
        round_trip(&words);
    }

    #[test]
    fn columns_are_bounded_and_must_be_consumed() {
        let mut bad = Cursor(&[1, 0]);
        for mask in [0, 128, 255] {
            assert!(Decoder::open(mask, &mut bad).is_err());
        }
        assert!(Decoder::open(1, &mut Cursor(&[0])).is_err());
        assert!(Decoder::open(1, &mut Cursor(&[2, 0])).is_err());
        let mut extra = Decoder::open(1, &mut Cursor(&[2, 1, 2])).unwrap();
        assert_eq!(extra.bits(0x5400_0000).unwrap(), 0x00ff_ffe0);
        assert!(extra.finish().is_err());
        for tail in [&[1, 0x80][..], &[2, 0x80, 0x20]] {
            let mut d = Decoder::open(Field::Memory.flag(), &mut Cursor(tail)).unwrap();
            assert!(d.bits(0xf940_0004).is_err());
        }
        let mut d = Decoder::open(Field::Wide.flag(), &mut Cursor(&[1, 0])).unwrap();
        assert!(d.bits(0xd280_0004).is_err());
        let mut d = Decoder::open(1, &mut Cursor(&[1, 0])).unwrap();
        assert!(d.bits(0x5400_0020).is_err());
    }
}

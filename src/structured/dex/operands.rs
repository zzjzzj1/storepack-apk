//! Optional subcolumns of the linked DEX instruction stream. A register or
//! opcode usually belongs with its neighbours, but the same instruction often
//! has a different branch displacement or constant in every method. The
//! opcode itself selects the subcolumn, with no per-instruction side table.
use super::{columns, join, narrow, read16, unzigzag, width, zigzag, Sink};
use crate::bytes::{invalid, var, Cursor, Result};

const MAIN: usize = 0;
const IF: usize = 1;
const CONSTANT: usize = 2;
const TARGET32: usize = 3;
const PAYLOAD: usize = 4;
const ARITHMETIC: usize = 5;
const GOTO8: usize = 6;
const GOTO16: usize = 7;
const IF_ZERO: usize = 8;
const CONST32: usize = 9;
const CONST16: usize = 10;
const COUNT: usize = 11;

// Only instructions without a reference operand or receiver-state update
// belong here. Switch and array data are opaque, including embedded opcodes.
pub(super) const fn lane(op: u8) -> usize {
    match op {
        0x00 => PAYLOAD, // also nop, whose payload has length zero
        0x13 => CONST16,
        0x14 => CONST32,
        0x15..=0x19 | 0x1b => CONSTANT,
        0x26 | 0x2a..=0x2c => TARGET32,
        0x28 => GOTO8,
        0x29 => GOTO16,
        0x32..=0x37 => IF,
        0x38..=0x3d => IF_ZERO,
        0xd0..=0xe2 => ARITHMETIC,
        _ => MAIN,
    }
}

#[derive(Default)]
pub(super) struct Encoder([Vec<u8>; COUNT]);

impl Encoder {
    /// Return true when this instruction was fully consumed.
    pub(super) fn write(
        &mut self,
        ops: &mut Vec<u8>,
        head: u16,
        units: usize,
        tail: &mut Cursor<'_>,
    ) -> Result<bool> {
        let index = lane(head as u8);
        if index == MAIN {
            return Ok(false);
        }
        let dst = &mut self.0[index];
        if index == GOTO8 {
            ops.push(head as u8);
            dst.push((head >> 8) as u8);
        } else {
            ops.extend(head.to_le_bytes());
            if matches!(index, GOTO16 | IF | IF_ZERO) {
                let offset = read16(tail)? as i16;
                var(dst, zigzag(offset as u32));
            } else {
                dst.extend_from_slice(tail.take(2 * (units - 1))?);
            }
        }
        Ok(true)
    }

    pub(super) fn finish(mut self, ops: Vec<u8>) -> Vec<u8> {
        self.0[MAIN] = ops;
        join(&self.0)
    }
}

pub(super) struct Decoder<'a>([Cursor<'a>; COUNT]);

impl<'a> Decoder<'a> {
    pub(super) fn open(ops: &mut Cursor<'a>) -> Result<Self> {
        let mut fields = columns(ops.0)?;
        *ops = std::mem::replace(&mut fields[MAIN], Cursor(&[]));
        Ok(Self(fields))
    }

    /// Consume a separated instruction, or leave a normal one untouched.
    #[inline]
    pub(super) fn read(
        &mut self,
        ops: &mut Cursor<'a>,
        left: usize,
        out: &mut Sink<'_>,
    ) -> Result<usize> {
        let Some(&op) = ops.0.first() else {
            return Err(invalid("missing DEX opcode"));
        };
        let index = usize::from(super::OPCODES[op as usize].column);
        let src = &mut self.0[index];
        match index {
            MAIN => Ok(0),
            GOTO8 => {
                out.copy(&[ops.byte()?, src.byte()?])?;
                Ok(1)
            }
            GOTO16 | IF | IF_ZERO => {
                if left < 2 {
                    return Err(invalid("DEX branch exceeds method"));
                }
                let offset = unzigzag(u32::from(narrow(src.var()?)?)) as u16;
                out.copy(ops.take(2)?)?;
                out.copy(&offset.to_le_bytes())?;
                Ok(2)
            }
            _ => {
                let head = read16(ops)?;
                let units = width(head, src.0, left)?;
                out.copy(&head.to_le_bytes())?;
                if units > 1 {
                    out.copy(src.take(2 * (units - 1))?)?;
                }
                Ok(units)
            }
        }
    }

    pub(super) fn finish(self) -> Result<()> {
        super::finish(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structured::dex::{encode_code, restore_code};

    fn method(data: &mut Vec<u8>, words: &[u16]) {
        data.extend([0; 12]);
        data.extend((words.len() as u32).to_le_bytes());
        for w in words {
            data.extend(w.to_le_bytes());
        }
    }

    fn check(src: &[u8], ends: &[usize]) {
        for split in [false, true] {
            let encoded = encode_code(src, ends, None, split).unwrap();
            let mut dst = vec![0; src.len()];
            restore_code(&encoded, &mut dst, None, split).unwrap();
            assert_eq!(src, dst);
        }
    }

    #[test]
    fn every_opcode_is_bounded_by_its_own_method() {
        let mut src = Vec::new();
        let mut ends = vec![0];
        for op in 0..=255u16 {
            let head = if op == 0 { 0 } else { op | 0xab00 };
            let units = width(head, &[0; 8], 5).unwrap();
            let code = [head, 0xfe28, 0xff39, 0x8000, 0xffff];
            method(&mut src, &code[..units]);
            ends.push(src.len());
        }
        check(&src, &ends);
    }

    #[test]
    fn all_signed_displacements_and_repeated_branches() {
        let mut words = Vec::new();
        for i in 0..=255u16 {
            words.push((i << 8) | 0x28);
        }
        for offset in 0..=u16::MAX {
            words.extend([0x0029, offset, 0x4132, offset, 0xcd39, offset]);
        }
        let mut src = Vec::new();
        method(&mut src, &words);
        check(&src, &[0, src.len()]);
    }

    #[test]
    fn invalid_operand_columns_cannot_consume_the_next_method() {
        fn one(main: &[u8], side: &[u8], left: usize) -> Result<()> {
            let mut cols: [Vec<u8>; COUNT] = Default::default();
            cols[MAIN].extend(main);
            cols[GOTO16].extend(side);
            let bytes = join(&cols);
            let mut ops = Cursor(&bytes);
            let mut reader = Decoder::open(&mut ops)?;
            let mut buf = [0; 4];
            let mut out = Sink {
                data: &mut buf,
                pos: 0,
            };
            reader.read(&mut ops, left, &mut out)?;
            reader.finish()
        }
        assert!(one(&[0x29, 0], &[1], 2).is_ok());
        assert!(one(&[0x29, 0], &[1], 1).is_err());
        assert!(one(&[0x29, 0], &[1, 1], 2).is_err());
        assert!(one(&[0x29, 0], &[0x80, 0x80, 4], 2).is_err());
        assert!(one(&[0x29], &[0], 2).is_err());
        assert!(one(&[0x28], &[], 1).is_err());
        assert!(one(&[0, 1], &[], 4).is_err());
    }
}

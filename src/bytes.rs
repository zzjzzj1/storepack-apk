use std::io::{self, ErrorKind};

pub(crate) type Result<T> = io::Result<T>;
pub(crate) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

#[derive(Clone, Copy)]
pub(crate) struct Cursor<'a>(pub &'a [u8]);

impl<'a> Cursor<'a> {
    #[inline]
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| invalid("truncated data"))?;
        self.0 = b;
        Ok(a)
    }
    #[inline]
    pub fn byte(&mut self) -> Result<u8> {
        let (&value, rest) = self
            .0
            .split_first()
            .ok_or_else(|| invalid("missing byte"))?;
        self.0 = rest;
        Ok(value)
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    #[inline]
    pub fn var(&mut self) -> Result<u32> {
        let first = self.byte()?;
        if first < 128 {
            return Ok(first.into());
        }
        let mut value = u32::from(first & 127);
        for shift in [7, 14, 21, 28] {
            let next = self.byte()?;
            if shift == 28 && next > 15 {
                return Err(invalid("invalid varint"));
            }
            value |= u32::from(next & 127) << shift;
            if next < 128 {
                return Ok(value);
            }
        }
        Err(invalid("invalid varint"))
    }
}

pub(crate) fn var(dst: &mut Vec<u8>, mut v: u32) {
    while v >= 128 {
        dst.push(v as u8 | 128);
        v >>= 7;
    }
    dst.push(v as u8);
}

pub(crate) struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}
impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    // Zero padding is for the lookup only. advance() checks the actual code width.
    #[inline]
    pub fn peek(&self) -> u32 {
        let i = self.pos >> 3;
        let tail = &self.data[i..];
        let word = if let Some(b) = tail.first_chunk::<4>() {
            u32::from_le_bytes(*b)
        } else {
            let mut b = [0; 4];
            b[..tail.len()].copy_from_slice(tail);
            u32::from_le_bytes(b)
        };
        word >> (self.pos & 7)
    }
    #[inline]
    pub fn advance(&mut self, n: u8) -> Result<()> {
        self.pos += n as usize;
        if self.pos > self.data.len() * 8 {
            return Err(invalid("truncated DEFLATE bits"));
        }
        Ok(())
    }
    #[inline]
    pub fn read(&mut self, n: u8) -> Result<u16> {
        let val = self.peek() & ((1u32 << n) - 1);
        self.advance(n)?;
        Ok(val as u16)
    }
    pub fn padding(&mut self) -> Result<u8> {
        Ok(self.read((self.pos.wrapping_neg() & 7) as u8)? as u8)
    }
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if !self.pos.is_multiple_of(8) {
            return Err(invalid("unaligned read"));
        }
        let i = self.pos / 8;
        let data = self
            .data
            .get(i..i + n)
            .ok_or_else(|| invalid("truncated stored block"))?;
        self.pos += n * 8;
        Ok(data)
    }
    pub fn at_end(&self) -> bool {
        self.pos == self.data.len() * 8
    }
    pub fn position(&self) -> usize {
        self.pos
    }
}

pub(crate) struct Writer<'a> {
    out: &'a mut [u8],
    pos: usize,
    acc: u64,
    used: u8,
}
impl<'a> Writer<'a> {
    pub fn new(out: &'a mut [u8]) -> Self {
        Self {
            out,
            pos: 0,
            acc: 0,
            used: 0,
        }
    }
    #[inline(always)]
    pub fn put(&mut self, bits: u32, n: u8) -> Result<()> {
        self.put_short(u64::from(bits), n)
    }
    // With a full word of output available at most seven bits are pending.
    // A literal or an unfused match (at most 48 bits) cannot spill that word.
    #[inline(always)]
    pub fn put_short(&mut self, bits: u64, n: u8) -> Result<()> {
        debug_assert!(n <= 56);
        self.append::<false>(bits, n)
    }
    #[inline]
    pub fn put_wide(&mut self, bits: u64, n: u8) -> Result<()> {
        // One literal (15 bits) and a length/distance pair (48 bits) fit in a word.
        self.append::<true>(bits, n)
    }
    #[inline(always)]
    fn append<const MAY_SPILL: bool>(&mut self, bits: u64, n: u8) -> Result<()> {
        debug_assert!(n <= 63 && bits >> n == 0);
        let old = self.used;
        let word = self.acc | (bits << old);
        let used = old + n;
        if let Some(target) = self.out[self.pos..].first_chunk_mut::<8>() {
            debug_assert!(old < 8);
            // Only complete bytes are committed. The next store can overlap the
            // rest of this word, but must stay inside this fragment's slice.
            *target = word.to_le_bytes();
            if !MAY_SPILL || used < 64 {
                self.pos += usize::from(used / 8);
                self.acc = word >> (used & !7);
                self.used = used & 7;
                return Ok(());
            }
            self.pos += 8;
            // Crossing 64 implies old > 0, including an exact fill.
            self.acc = bits >> (64 - old);
            self.used = used - 64;
        } else {
            // Keep the short tail in the accumulator until flush_bytes().
            if used >= 64 {
                return Err(invalid("DEFLATE exceeds declared size"));
            }
            self.acc = word;
            self.used = used;
        }
        Ok(())
    }
    pub fn pad(&mut self, value: u8) -> Result<()> {
        let n = self.used.wrapping_neg() & 7;
        if u16::from(value) >= 1u16 << n {
            return Err(invalid("invalid padding bits"));
        }
        self.put(u32::from(value), n)
    }
    fn flush_bytes(&mut self) -> Result<()> {
        if !self.used.is_multiple_of(8) {
            return Err(invalid("unaligned write"));
        }
        let n = usize::from(self.used / 8);
        self.out
            .get_mut(self.pos..self.pos + n)
            .ok_or_else(|| invalid("DEFLATE exceeds declared size"))?
            .copy_from_slice(&self.acc.to_le_bytes()[..n]);
        self.pos += n;
        self.used = 0;
        self.acc = 0;
        Ok(())
    }
    pub fn bytes(&mut self, data: &[u8]) -> Result<()> {
        self.flush_bytes()?;
        let end = self.pos + data.len();
        self.out
            .get_mut(self.pos..end)
            .ok_or_else(|| invalid("stored block exceeds declared size"))?
            .copy_from_slice(data);
        self.pos = end;
        Ok(())
    }
    pub fn finish(mut self) -> Result<()> {
        self.flush_bytes()?;
        if self.pos != self.out.len() {
            return Err(invalid("wrong reconstructed DEFLATE size"));
        }
        Ok(())
    }
    /// The following fragment owns the boundary byte and carries its low bits.
    pub fn finish_fragment(mut self) -> Result<()> {
        self.used &= !7;
        self.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::Writer;

    #[test]
    fn short_codes_fit_with_every_carry_and_short_output_tail() {
        for offset in 0..8u8 {
            for width in 0..=56u8 {
                let prefix = (1u32 << offset) - 1;
                let bits = 0x00bc_1234_5678_9abcu64 & ((1u64 << width) - 1);
                let expected = (u64::from(prefix) | (bits << offset)).to_le_bytes();
                let n = usize::from((offset + width) / 8);
                for size in [n, 8] {
                    let mut out = [0xcc; 10];
                    let mut writer = Writer::new(&mut out[1..1 + size]);
                    writer.put(prefix, offset).unwrap();
                    writer.put_short(bits, width).unwrap();
                    if size == n {
                        writer.finish_fragment().unwrap();
                    } else {
                        writer.put(0, 1).unwrap();
                        writer.put_wide(0, 63 - offset - width).unwrap();
                        writer.finish().unwrap();
                    }
                    assert_eq!(&out[1..1 + size], &expected[..size]);
                    assert_eq!((out[0], out[1 + size]), (0xcc, 0xcc));
                }
            }
        }
    }

    #[test]
    fn fused_words_at_every_bit_offset_stay_in_the_fragment() {
        let pair = 0x7234_5678_9abc_def0u64;
        let next = 0x9876_5432_10abu64;
        for offset in 0..8 {
            let prefix = (1u64 << offset) - 1;
            let expected = u128::from(prefix)
                | (u128::from(pair) << offset)
                | (u128::from(next) << (offset + 63))
                | (0xa5u128 << (offset + 111));
            let mut guarded = [0xcc; 18];
            let mut writer = Writer::new(&mut guarded[1..17]);
            writer.put_wide(prefix, offset).unwrap();
            writer.put_wide(pair, 63).unwrap();
            writer.put_wide(next, 48).unwrap();
            writer.put(0xa5, 17 - offset).unwrap();
            writer.finish().unwrap();
            assert_eq!(guarded[1..17], expected.to_le_bytes());
            assert_eq!((guarded[0], guarded[17]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn short_fragment_drops_only_unfinished_bits() {
        let mut out = [0; 7];
        let mut writer = Writer::new(&mut out);
        writer.put_wide((1 << 63) - 1, 63).unwrap();
        writer.finish_fragment().unwrap();
        assert_eq!(out, [0xff; 7]);

        let mut writer = Writer::new(&mut out);
        writer.put_wide(0, 63).unwrap();
        assert!(writer.put(0, 1).is_err());
    }
}

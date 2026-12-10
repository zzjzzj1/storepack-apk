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
        if self.pos % 8 != 0 {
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
    #[inline]
    pub fn put(&mut self, bits: u32, n: u8) -> Result<()> {
        self.put_wide(u64::from(bits), n)
    }
    #[inline]
    pub fn put_wide(&mut self, bits: u64, n: u8) -> Result<()> {
        let old = self.used;
        self.acc |= bits << old;
        self.used = old + n;
        if self.used >= 64 {
            let target = self
                .out
                .get_mut(self.pos..self.pos + 8)
                .ok_or_else(|| invalid("DEFLATE exceeds declared size"))?;
            target.copy_from_slice(&self.acc.to_le_bytes());
            self.pos += 8;
            // A call supplies at most 48 bits, so crossing 64 implies old > 0.
            self.acc = bits >> (64 - old);
            self.used -= 64;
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
        if self.used % 8 != 0 {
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

//! Shared packet restoration and fallible allocation helpers. In particular, do not box a
//! TryReserveError or allocate an error string after an allocation has failed.
use crate::bytes::{invalid, Result};
use std::io::{self, BufRead, Read};
use zstd::zstd_safe::{self, zstd_sys, DCtx};

pub(crate) fn buffer(len: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

/// Buffered input with fallible storage. Keep the BufReader fast path that
/// skips the intermediate copy for large reads on an empty buffer.
pub(crate) struct Buffered<R> {
    inner: R,
    data: Vec<u8>,
    start: usize,
    end: usize,
}

impl<R> Buffered<R> {
    pub(crate) fn new(inner: R, capacity: usize) -> Result<Self> {
        Ok(Self {
            inner,
            data: buffer(capacity)?,
            start: 0,
            end: 0,
        })
    }

    pub(crate) fn buffer(&self) -> &[u8] {
        &self.data[self.start..self.end]
    }

    pub(crate) fn get_ref(&self) -> &R {
        &self.inner
    }
}

impl<R: Read> BufRead for Buffered<R> {
    fn fill_buf(&mut self) -> Result<&[u8]> {
        if self.start == self.end {
            self.end = self.inner.read(&mut self.data)?;
            self.start = 0;
        }
        Ok(self.buffer())
    }

    fn consume(&mut self, amount: usize) {
        self.start += amount.min(self.end - self.start);
    }
}

impl<R: Read> Read for Buffered<R> {
    fn read(&mut self, dst: &mut [u8]) -> Result<usize> {
        if self.start == self.end && dst.len() >= self.data.len() {
            return self.inner.read(dst);
        }
        let n = self.fill_buf()?.read(dst)?;
        self.consume(n);
        Ok(n)
    }
}

pub(crate) fn context() -> Result<DCtx<'static>> {
    DCtx::try_create().ok_or_else(|| io::ErrorKind::OutOfMemory.into())
}

pub(crate) fn zstd_error(code: zstd_safe::ErrorCode) -> io::Error {
    // SAFETY: this pure conversion takes a Zstd return value, no pointers.
    if unsafe { zstd_sys::ZSTD_getErrorCode(code) }
        == zstd_sys::ZSTD_ErrorCode::ZSTD_error_memory_allocation
    {
        io::ErrorKind::OutOfMemory.into()
    } else {
        invalid(zstd_safe::get_error_name(code))
    }
}

pub(crate) fn validate_frame_header(prefix: &[u8], plan_bytes: usize) -> Result<()> {
    if !prefix.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
        || !prefix.get(4).is_some_and(|flags| flags & 4 != 0)
        || zstd::zstd_safe::get_frame_content_size(prefix).ok() != Some(Some(plan_bytes as u64))
    {
        return Err(invalid("invalid Zstd frame header or content size"));
    }
    Ok(())
}

pub(crate) fn inflate(frame: &[u8], plan_bytes: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    body.try_reserve_exact(plan_bytes)
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    let size = context()?
        .decompress(&mut body, frame)
        .map_err(zstd_error)?;
    if size != plan_bytes {
        return Err(invalid("incorrect decoded column size"));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_failure_is_a_non_allocating_io_error() {
        assert_eq!(
            buffer(usize::MAX).unwrap_err().kind(),
            io::ErrorKind::OutOfMemory
        );
        assert_eq!(buffer(13).unwrap(), [0; 13]);
    }
}

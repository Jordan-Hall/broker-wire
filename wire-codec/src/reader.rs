use crate::error::{ProtocolError, Result};

/// Forward-only cursor over a byte slice; every multi-byte read is little-endian.
pub(crate) struct Reader<'a> {
    /// Bytes not yet consumed.
    pub(crate) remaining: &'a [u8],
}

impl std::fmt::Debug for Reader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reader")
            .field("remaining_len", &self.remaining.len())
            .finish()
    }
}

impl<'a> Reader<'a> {
    /// Start reading at the beginning of `bytes`.
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { remaining: bytes }
    }
    /// Consume `size` bytes; fails with `truncated message` if fewer remain.
    pub(crate) fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        if size > self.remaining.len() {
            return Err(ProtocolError::new("truncated message"));
        }
        let (a, b) = self.remaining.split_at(size);
        self.remaining = b;
        Ok(a)
    }
    /// Consume one byte.
    pub(crate) fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    /// Consume a little-endian `u16`.
    pub(crate) fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    /// Consume a little-endian `i32`.
    pub(crate) fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    /// Consume a little-endian `u64`.
    pub(crate) fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    /// Read an `i32` record count and check it against the bytes left.
    ///
    /// Fails with `invalid record count` if the count is negative or larger
    /// than `remaining / minimum_stride` (a stride of 0 is treated as 1), so a
    /// hostile count cannot trigger a large allocation.
    pub(crate) fn count(&mut self, minimum_stride: usize) -> Result<usize> {
        let count = self.i32()?;
        if count < 0 || count as usize > self.remaining.len() / minimum_stride.max(1) {
            return Err(ProtocolError::new("invalid record count"));
        }
        Ok(count as usize)
    }
}

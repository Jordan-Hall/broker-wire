//! Bit-level packed-integer codec used by the live/snapshot quote records.
//!
//! Bits are laid out LSB-first within each byte. A packed integer is a run of
//! `k`-bit unit digits (k=2) that sum to the number of 2-bit groups in the
//! value, terminated by the first non-`sentinel` digit, followed by that many
//! value bits. `strict_boundary` advances to the next byte boundary — and, when
//! already aligned, still consumes a full padding byte. This is part of the wire
//! format and is preserved exactly.

use crate::error::{ProtocolError, Result};

fn bitlen(v: u128) -> u32 {
    128 - v.leading_zeros()
}

/// An LSB-first bit reader over a byte slice, with packed-integer decoding.
///
/// Reads never go past `limit` bits; a read that would is rejected with a
/// truncation error and leaves the position unchanged.
pub struct BitReader<'a> {
    data: &'a [u8],
    limit: usize,
    /// Current read position, in bits from the start of the data.
    pub position: usize,
    /// Width in bits of one unit digit in packed integers (1 to 8; 2 on the
    /// wire).
    pub k: usize,
}

impl std::fmt::Debug for BitReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BitReader")
            .field("position", &self.position)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl<'a> BitReader<'a> {
    /// Read all of `data` from bit 0 with the wire digit width `k = 2`.
    pub fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            limit: data.len() * 8,
            position: 0,
            k: 2,
        }
    }
    /// Like [`BitReader::new`], but start reading at bit `position`.
    ///
    /// The position is not checked here; a position past the end makes the
    /// first read fail.
    pub fn with_position(data: &'a [u8], position: usize) -> Self {
        BitReader {
            data,
            limit: data.len() * 8,
            position,
            k: 2,
        }
    }

    /// Read at most the first `limit` bits of `data` with digit width `k`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when `limit` exceeds the number of bits in
    /// `data`, or when `k` is outside `1..=8`.
    pub fn with_limit(data: &'a [u8], limit: usize, k: usize) -> Result<Self> {
        if limit > data.len() * 8 || !(1..=8).contains(&k) {
            return Err(ProtocolError::new("invalid packed stream bounds"));
        }
        Ok(Self {
            data,
            limit,
            position: 0,
            k,
        })
    }

    /// Read `count` bits (at most 64), least-significant bit first, and
    /// advance the position. Reading zero bits returns `0`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when `count` is greater than 64 or fewer
    /// than `count` bits remain before the limit.
    #[inline]
    pub fn bits(&mut self, count: usize) -> Result<u64> {
        if count > 64 || self.position.saturating_add(count) > self.limit {
            return Err(ProtocolError::new("truncated bit field"));
        }
        if count == 0 {
            return Ok(0);
        }
        let byte_pos = self.position >> 3;
        let bit_off = self.position & 7;
        self.position += count;
        if bit_off + count <= 64 && byte_pos + 8 <= self.data.len() {
            let word = u64::from_le_bytes(self.data[byte_pos..byte_pos + 8].try_into().unwrap())
                >> bit_off;
            let mask = if count == 64 {
                u64::MAX
            } else {
                (1u64 << count) - 1
            };
            return Ok(word & mask);
        }
        let mut value = 0u64;
        let mut filled = 0usize;
        let mut idx = byte_pos;
        let mut off = bit_off;
        while filled < count {
            let take = (8 - off).min(count - filled);
            let mask = if take == 8 { 0xffu8 } else { (1u8 << take) - 1 };
            let chunk = ((self.data[idx] >> off) & mask) as u64;
            value |= chunk << filled;
            filled += take;
            idx += 1;
            off = 0;
        }
        Ok(value)
    }

    /// Read the run of unit digits and return how many value bits follow
    /// (twice the digit sum), rejecting a length larger than `width`.
    fn prefix(&mut self, width: usize) -> Result<usize> {
        if !(1..=8).contains(&self.k) || !matches!(width, 8 | 16 | 32 | 64) {
            return Err(ProtocolError::new("unsupported packed width"));
        }
        let sentinel = (1u64 << self.k) - 1;
        let mut units = 0u64;
        loop {
            let digit = self.bits(self.k)?;
            units += digit;
            if 2 * units as usize > width {
                return Err(ProtocolError::new("packed integer exceeds storage width"));
            }
            if digit != sentinel {
                break;
            }
        }
        Ok(2 * units as usize)
    }

    /// Read a sign-magnitude packed integer for a `width`-bit storage type:
    /// the unit-digit prefix, one sign bit (set means negative), then the
    /// magnitude bits.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when `width` is not 8, 16, 32 or 64, when
    /// the digit width `k` is outside `1..=8`, when the encoded length exceeds
    /// `width` bits, or when the data is truncated.
    pub fn signed_magnitude(&mut self, width: usize) -> Result<i128> {
        let length = self.prefix(width)?;
        let negative = self.bits(1)? != 0;
        let value = self.bits(length)? as i128;
        Ok(if negative { -value } else { value })
    }

    /// Read a packed integer for a `width`-bit storage type: the unit-digit
    /// prefix followed by the value bits (there is no separate sign bit).
    ///
    /// When `signed`, the value is read as a two's-complement number of
    /// `width` bits, so a set top storage bit makes it negative.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when `width` is not 8, 16, 32 or 64, when
    /// the digit width `k` is outside `1..=8`, when the encoded length exceeds
    /// `width` bits, or when the data is truncated.
    pub fn packed(&mut self, width: usize, signed: bool) -> Result<i128> {
        let length = self.prefix(width)?;
        let value = self.bits(length)? as u128;
        if signed && value & (1u128 << (width - 1)) != 0 {
            Ok(value as i128 - (1i128 << width))
        } else {
            Ok(value as i128)
        }
    }

    /// Consume to the next byte boundary (a full byte when already aligned),
    /// returning the number of padding bits (1 to 8) and their value.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when the padding extends past the limit.
    pub fn strict_boundary(&mut self) -> Result<(usize, u64)> {
        let end = 8 * (self.position / 8 + 1);
        let count = end - self.position;
        let padding = self.bits(count)?;
        Ok((count, padding))
    }
}

/// An LSB-first bit writer, the inverse of [`BitReader`].
///
/// Bits are ORed into [`BitWriter::data`], which grows as needed; the last
/// byte is zero-padded in its unused high bits.
///
/// `BitWriter::default()` leaves `k` at 0, which is not a valid digit width for
/// packed integers; use [`BitWriter::new`] to get the wire width of 2.
#[derive(Debug, Default)]
pub struct BitWriter {
    /// The bytes written so far.
    pub data: Vec<u8>,
    /// Current write position, in bits from the start of `data`.
    pub position: usize,
    /// Width in bits of one unit digit in packed integers (1 to 8; 2 on the
    /// wire).
    pub k: usize,
}

impl BitWriter {
    /// Create an empty writer with the wire digit width `k = 2`.
    pub fn new() -> Self {
        BitWriter {
            data: Vec::new(),
            position: 0,
            k: 2,
        }
    }

    /// Append the low `count` bits of `value`, least-significant bit first.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when `value` needs more than `count` bits.
    pub fn bits(&mut self, value: u128, count: usize) -> Result<()> {
        if bitlen(value) as usize > count {
            return Err(ProtocolError::new("value does not fit bit field"));
        }
        if count == 0 {
            return Ok(());
        }
        let needed_bytes = (self.position + count).div_ceil(8);
        if self.data.len() < needed_bytes {
            self.data.resize(needed_bytes, 0);
        }
        let mut written = 0usize;
        let mut idx = self.position >> 3;
        let mut off = self.position & 7;
        while written < count {
            let take = (8 - off).min(count - written);
            let mask = if take == 8 { 0xffu8 } else { (1u8 << take) - 1 };
            let chunk = ((value >> written) as u8) & mask;
            self.data[idx] |= chunk << off;
            written += take;
            idx += 1;
            off = 0;
        }
        self.position += count;
        Ok(())
    }

    /// Write a packed integer for a `width`-bit storage type: the unit-digit
    /// prefix followed by the value bits.
    ///
    /// Accepts `-(2^(width-1)) <= value < 2^width`; negative values are written
    /// as `width`-bit two's complement. `width` is expected to be 8, 16, 32 or
    /// 64 and is not otherwise validated.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when `value` is outside the accepted range.
    pub fn packed(&mut self, value: i128, width: usize) -> Result<()> {
        let lo = -(1i128 << (width - 1));
        let hi = 1i128 << width;
        if !(lo <= value && value < hi) {
            return Err(ProtocolError::new("integer out of range"));
        }
        let masked = (value as u128) & ((1u128 << width) - 1);
        let mut units = bitlen(masked).div_ceil(2) as u64;
        let length = 2 * units as usize;
        let sentinel = (1u64 << self.k) - 1;
        while units >= sentinel {
            self.bits(sentinel as u128, self.k)?;
            units -= sentinel;
        }
        self.bits(units as u128, self.k)?;
        self.bits(masked, length)?;
        Ok(())
    }

    /// Write a sign-magnitude packed integer for a `width`-bit storage type:
    /// the unit-digit prefix, one sign bit (set means negative), then the
    /// magnitude bits.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when `width` is not 8, 16, 32 or 64, when
    /// the magnitude of `value` does not fit in `width` bits, or when the digit
    /// width `k` is outside `1..=8`.
    pub fn signed_magnitude(&mut self, value: i128, width: usize) -> Result<()> {
        if !matches!(width, 8 | 16 | 32 | 64)
            || value.unsigned_abs() >= (1u128 << width)
            || !(1..=8).contains(&self.k)
        {
            return Err(ProtocolError::new("signed magnitude outside storage width"));
        }
        let magnitude = value.unsigned_abs();
        let mut units = bitlen(magnitude).div_ceil(2) as u64;
        let length = units as usize * 2;
        let sentinel = (1u64 << self.k) - 1;
        while units >= sentinel {
            self.bits(sentinel as u128, self.k)?;
            units -= sentinel;
        }
        self.bits(units as u128, self.k)?;
        self.bits(u128::from(value < 0), 1)?;
        self.bits(magnitude, length)
    }

    /// Write zero padding up to the next byte boundary (a full zero byte when
    /// already aligned), mirroring [`BitReader::strict_boundary`].
    pub fn strict_boundary(&mut self) -> Result<()> {
        let count = 8 * (self.position / 8 + 1) - self.position;
        self.bits(0, count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hexutil::encode;

    #[test]
    fn packed_round_trips_all_widths() {
        for width in [8usize, 16, 32, 64] {
            let cases = [0i128, 1, 3, 4, (1i128 << width) - 1, 1i128 << (width - 1)];
            for value in cases {
                let mut w = BitWriter::new();
                w.packed(value, width).unwrap();
                let got = BitReader::new(&w.data).packed(width, false).unwrap();
                assert_eq!(got, value, "width {width} value {value}");
            }
        }
    }

    #[test]
    fn packed_signed_interpretation() {
        for width in [16usize, 32, 64] {
            let mut w = BitWriter::new();
            w.packed(-2, width).unwrap();
            assert_eq!(BitReader::new(&w.data).packed(width, true).unwrap(), -2);
        }
    }

    #[test]
    fn strict_alignment_inserts_full_byte() {
        let mut w = BitWriter::new();
        w.bits(5, 8).unwrap();
        w.strict_boundary().unwrap();
        assert_eq!(encode(&w.data), "0500");
        let mut r = BitReader::with_position(&w.data, 8);
        assert_eq!(r.strict_boundary().unwrap(), (8, 0));
    }
}

//! Client-originated command requests that carry fixed structures: trade
//! history (command 101), password change (command 107 subtype 12) and tick
//! history (command 105 subtype 14). Each is session-encoded and uncompressed
//! in the supported path; this module builds the plaintext bodies.

use crate::crypto::password_hash;
use crate::error::{ProtocolError, Result};
use crate::subscription::date_token;

/// UTF-16LE, null-padded/truncated to `size` bytes.
fn utf16_field(s: &str, size: usize) -> Vec<u8> {
    let mut v: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    v.resize(size, 0);
    v
}

/// Trade-history request (command 101). Subtype 32 requests orders, 33 deals.
/// This builds the no-cache form (21 bytes, cache count zero).
///
/// `from_time` and `to_time` are written as little-endian i64 values; the
/// subtype byte is written as given, without validation.
pub fn make_trade_history_request(subtype: u8, from_time: i64, to_time: i64) -> Vec<u8> {
    let mut out = vec![subtype];
    out.extend_from_slice(&from_time.to_le_bytes());
    out.extend_from_slice(&to_time.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // cached window count
    out
}

/// Password-change request (command 107 subtype 12). `is_investor` selects the
/// investor password (flag 1) instead of the main password (flag 0). The digest
/// is the ordinary password hash of the new password.
pub fn make_password_change(login: u64, new_password: &str, is_investor: bool) -> Vec<u8> {
    let mut out = vec![12u8, u8::from(is_investor)];
    out.extend_from_slice(&password_hash(login, new_password));
    out
}

/// The fixed 499-byte request descriptor embedded in a tick-history request.
///
/// It holds the symbol as 64 bytes of null-padded UTF-16LE (the symbol is
/// truncated to 32 UTF-16 units), the date `token` twice, a few constant
/// fields, and 400 trailing zero bytes. No validation is performed here.
pub fn request_descriptor_499(symbol: &str, token: u16) -> Vec<u8> {
    let mut d = Vec::with_capacity(499);
    d.extend_from_slice(&499u16.to_le_bytes()); // 0
    d.extend_from_slice(&utf16_field(symbol, 64)); // 2
    d.extend_from_slice(&token.to_le_bytes()); // 66
    d.extend_from_slice(&token.to_le_bytes()); // 68 (repeated)
    d.extend_from_slice(&0i32.to_le_bytes()); // 70
    d.extend_from_slice(&0i32.to_le_bytes()); // 74
    d.extend_from_slice(&0i32.to_le_bytes()); // 78
    d.extend_from_slice(&0i32.to_le_bytes()); // 82
    d.push(2u8); // 86
    d.extend_from_slice(&0i32.to_le_bytes()); // 87
    d.extend_from_slice(&5u16.to_le_bytes()); // 91
    d.extend_from_slice(&6u16.to_le_bytes()); // 93
    d.extend_from_slice(&1u32.to_le_bytes()); // 95
    d.extend(std::iter::repeat_n(0u8, 400)); // 99..499
    d
}

/// Tick-history request (command 105 subtype 14), no-cache form (574 bytes).
///
/// # Errors
///
/// Same as [`make_cached_tick_history_request`] with an empty cache.
pub fn make_tick_history_request(
    symbol: &str,
    year: i32,
    month: i32,
    day: i32,
    request_parameter: u32,
) -> Result<Vec<u8>> {
    make_cached_tick_history_request(symbol, year, month, day, request_parameter, &[])
}

/// Tick-history request (command 105 subtype 14) that also lists already-held
/// cache windows, so the server can skip data the caller has.
///
/// Layout: subtype byte `14`, symbol (64 bytes UTF-16LE, null padded), date
/// token (u16), `request_parameter` (u32), cache count (u32), one 24-byte
/// entry per cache window (`date`, 2 zero bytes, `time`, `size`, 4 zero
/// bytes, `flags`, 2 zero bytes, `crc`), then the 499-byte descriptor from
/// [`request_descriptor_499`]. All integers are little-endian. Cache values
/// are replayed as given.
///
/// # Errors
///
/// Returns an error if `symbol` is empty, longer than 31 UTF-16 units,
/// contains a NUL, if `cache` has more than 4096 entries, or if the date is
/// rejected by [`date_token`].
pub fn make_cached_tick_history_request(
    symbol: &str,
    year: i32,
    month: i32,
    day: i32,
    request_parameter: u32,
    cache: &[crate::tick_history::TickCache],
) -> Result<Vec<u8>> {
    if symbol.is_empty()
        || symbol.encode_utf16().count() > 31
        || symbol.contains('\0')
        || cache.len() > 4096
    {
        return Err(ProtocolError::new("invalid tick history symbol/cache size"));
    }
    let token = date_token(year, month, day)?;
    let mut out = vec![14u8];
    out.extend_from_slice(&utf16_field(symbol, 64));
    out.extend_from_slice(&token.to_le_bytes());
    out.extend_from_slice(&request_parameter.to_le_bytes());
    out.extend_from_slice(&(cache.len() as u32).to_le_bytes());
    for c in cache {
        out.extend_from_slice(&c.date.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out.extend_from_slice(&c.time.to_le_bytes());
        out.extend_from_slice(&c.size.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&c.flags.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out.extend_from_slice(&c.crc.to_le_bytes());
    }
    out.extend_from_slice(&request_descriptor_499(symbol, token));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hexutil::encode;

    #[test]
    fn trade_history_fixture() {
        let body = make_trade_history_request(32, 1700000000, 1700086400);
        assert_eq!(encode(&body), "2000f1536500000000804255650000000000000000");
    }

    #[test]
    fn password_change_fixture() {
        let body = make_password_change(12345678, "ExampleNewPass", false);
        assert_eq!(encode(&body), "0c00058201a75078d0ec3bf649cbd29b62c4");
    }

    #[test]
    fn tick_history_request_shape() {
        let body = make_tick_history_request("EURUSD", 2023, 11, 14, 0).unwrap();
        assert_eq!(body.len(), 574);
        assert_eq!(body[0], 14);
        assert_eq!(request_descriptor_499("EURUSD", 27502).len(), 499);
    }
    #[test]
    fn tick_continuation_replays_cache_tokens_without_recomputing_them() {
        let cache = crate::tick_history::TickCache {
            date: 27502,
            time: 42,
            size: 128,
            flags: 6,
            crc: 0xdeadbeef,
        };
        let bytes = make_cached_tick_history_request("EURUSD", 2023, 11, 14, 0, &[cache]).unwrap();
        assert_eq!(bytes.len(), 598);
        assert_eq!(&bytes[71..75], &1u32.to_le_bytes());
        assert_eq!(&bytes[75..77], &27502u16.to_le_bytes());
        assert_eq!(&bytes[79..83], &42i32.to_le_bytes());
        assert_eq!(&bytes[91..93], &6u16.to_le_bytes());
        assert_eq!(&bytes[95..99], &0xdeadbeefu32.to_le_bytes());
    }
}

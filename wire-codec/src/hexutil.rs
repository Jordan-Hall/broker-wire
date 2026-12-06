//! Minimal hex encode/decode used by fixtures and tests. Kept dependency-free.

const HEX: &[u8; 16] = b"0123456789abcdef";

#[inline]
fn nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => panic!("valid hex"),
    }
}

/// Lowercase, separator-free hex (the fixture convention).
pub fn encode(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0x0f) as usize]);
    }
    // SAFETY: `HEX` contains only ASCII bytes.
    unsafe { String::from_utf8_unchecked(out) }
}

/// Decode lowercase/uppercase hex with no separators. Panics on malformed input
/// (only fed trusted, in-repo fixtures and literals).
pub fn decode(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    assert!(bytes.len().is_multiple_of(2), "odd-length hex");
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for &[hi, lo] in bytes.as_chunks::<2>().0 {
        out.push((nibble(hi) << 4) | nibble(lo));
    }
    out
}

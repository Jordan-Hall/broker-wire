//! Minimal hex encode/decode used by fixtures, tests and fixed login values.
//! Kept dependency-free.

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Lowercase, separator-free hex (the fixture convention).
#[allow(dead_code)]
pub(crate) fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

fn nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => panic!("valid hex"),
    }
}

/// Decode lowercase/uppercase hex with no separators.
///
/// # Panics
///
/// Panics on odd-length or non-hex input. Only called with in-repo literals.
pub(crate) fn decode(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    assert!(bytes.len().is_multiple_of(2), "odd-length hex");
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for &[hi, lo] in bytes.as_chunks::<2>().0 {
        out.push((nibble(hi) << 4) | nibble(lo));
    }
    out
}

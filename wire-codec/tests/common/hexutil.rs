//! Hex helpers shared by the integration tests.

#![allow(dead_code)]

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Lowercase, separator-free hex.
pub(crate) fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

/// Decode hex with no separators. Panics on malformed input.
pub(crate) fn decode(s: &str) -> Vec<u8> {
    fn nibble(b: u8) -> u8 {
        match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => panic!("valid hex"),
        }
    }
    let bytes = s.as_bytes();
    assert!(bytes.len().is_multiple_of(2), "odd-length hex");
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[hi, lo]| (nibble(hi) << 4) | nibble(lo))
        .collect()
}

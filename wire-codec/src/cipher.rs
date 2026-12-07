//! The two byte-feedback stream ciphers the protocol uses.
//!
//! They look alike and are not the same. Keep them separate:
//!
//! * [`startup_encrypt`]/[`startup_decrypt`] — the handshake cipher. Feedback is
//!   the CIPHERTEXT byte, and the keystream index restarts at 0 for every call.
//! * [`SessionCipher`] — the post-handshake cipher. Feedback is the PLAINTEXT
//!   byte, and the key position persists across calls for the life of the
//!   connection (state crosses packet boundaries).

use crate::error::{ProtocolError, Result};
use zeroize::{Zeroize, Zeroizing};

/// Fixed key for the handshake cipher.
pub const STARTUP_KEY: [u8; 16] = [
    0x41, 0xb6, 0x7f, 0x58, 0x38, 0x0c, 0xf0, 0x2d, 0x7b, 0x39, 0x08, 0xfe, 0x21, 0xbb, 0x41, 0x58,
];

/// Salt mixed into the one-time-password key derivation.
pub const OTP_SALT: [u8; 16] = [
    0xf0, 0x11, 0xd6, 0x96, 0x50, 0xf6, 0x14, 0x1d, 0xd7, 0xd2, 0x1f, 0x01, 0x5a, 0x1b, 0xad, 0xf9,
];

/// Encipher `data` with the handshake cipher under `key`.
///
/// Feedback is the ciphertext byte; the key index restarts at 0 on every call,
/// and the key repeats cyclically.
///
/// # Errors
///
/// Returns a [`ProtocolError`] when `key` is empty.
pub fn startup_encrypt(data: &[u8], key: &[u8]) -> Result<Vec<u8>> {
    let key_len = key.len();
    if key_len == 0 {
        return Err(ProtocolError::new("empty cipher key"));
    }
    let mut previous = 0u8;
    let mut key_idx = 0usize;
    let mut out = Vec::with_capacity(data.len());
    for &plain in data {
        previous = plain ^ previous.wrapping_add(key[key_idx]);
        out.push(previous);
        key_idx += 1;
        if key_idx == key_len {
            key_idx = 0;
        }
    }
    Ok(out)
}

/// Decipher `data` produced by [`startup_encrypt`] under the same `key`.
///
/// # Errors
///
/// Returns a [`ProtocolError`] when `key` is empty.
pub fn startup_decrypt(data: &[u8], key: &[u8]) -> Result<Vec<u8>> {
    let key_len = key.len();
    if key_len == 0 {
        return Err(ProtocolError::new("empty cipher key"));
    }
    let mut previous = 0u8;
    let mut key_idx = 0usize;
    let mut out = Vec::with_capacity(data.len());
    for &cipher in data {
        out.push(cipher ^ previous.wrapping_add(key[key_idx]));
        previous = cipher;
        key_idx += 1;
        if key_idx == key_len {
            key_idx = 0;
        }
    }
    Ok(out)
}

/// Handshake-encipher `data` with the fixed [`STARTUP_KEY`].
pub fn startup_encrypt_default(data: &[u8]) -> Vec<u8> {
    startup_encrypt(data, &STARTUP_KEY).expect("static key is non-empty")
}
/// Handshake-decipher `data` with the fixed [`STARTUP_KEY`].
pub fn startup_decrypt_default(data: &[u8]) -> Vec<u8> {
    startup_decrypt(data, &STARTUP_KEY).expect("static key is non-empty")
}

/// The stateful session cipher. Feedback is the plaintext byte; `position`
/// advances through the key and never resets, so encrypting a message split
/// into chunks yields the same bytes as encrypting it whole.
///
/// The key is wiped from memory when the cipher is dropped, and the `Debug`
/// output shows only [`SessionCipher::position`].
pub struct SessionCipher {
    key: Zeroizing<Vec<u8>>,
    /// The last plaintext byte processed: the feedback for the next byte
    /// (`0` before any data).
    pub previous_plain: u8,
    /// Total number of bytes processed so far. The key index is
    /// `position % key.len()`.
    pub position: usize,
}

impl std::fmt::Debug for SessionCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionCipher")
            .field("position", &self.position)
            .finish_non_exhaustive()
    }
}

impl SessionCipher {
    /// Create a cipher at position 0 with zero feedback.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when `key` is empty.
    pub fn new(key: &[u8]) -> Result<Self> {
        if key.is_empty() {
            return Err(ProtocolError::new("empty session key"));
        }
        Ok(SessionCipher {
            key: Zeroizing::new(key.to_vec()),
            previous_plain: 0,
            position: 0,
        })
    }

    /// Encipher `data` in place and advance the cipher state.
    pub fn encrypt_in_place(&mut self, data: &mut [u8]) {
        let key = self.key.as_slice();
        let key_len = key.len();
        let mut prev = self.previous_plain;
        let mut key_idx = self.position % key_len;
        if key_len == 16 {
            for slot in data.iter_mut() {
                let plain = *slot;
                *slot = plain ^ prev.wrapping_add(key[key_idx]);
                prev = plain;
                key_idx = (key_idx + 1) & 15;
            }
        } else {
            for slot in data.iter_mut() {
                let plain = *slot;
                *slot = plain ^ prev.wrapping_add(key[key_idx]);
                prev = plain;
                key_idx += 1;
                if key_idx == key_len {
                    key_idx = 0;
                }
            }
        }
        self.previous_plain = prev;
        self.position += data.len();
    }

    /// Decipher `data` in place and advance the cipher state.
    pub fn decrypt_in_place(&mut self, data: &mut [u8]) {
        let key = self.key.as_slice();
        let key_len = key.len();
        let mut prev = self.previous_plain;
        let mut key_idx = self.position % key_len;
        if key_len == 16 {
            for slot in data.iter_mut() {
                let plain = *slot ^ prev.wrapping_add(key[key_idx]);
                *slot = plain;
                prev = plain;
                key_idx = (key_idx + 1) & 15;
            }
        } else {
            for slot in data.iter_mut() {
                let plain = *slot ^ prev.wrapping_add(key[key_idx]);
                *slot = plain;
                prev = plain;
                key_idx += 1;
                if key_idx == key_len {
                    key_idx = 0;
                }
            }
        }
        self.previous_plain = prev;
        self.position += data.len();
    }

    /// Encipher `data` into a new vector and advance the cipher state.
    pub fn encrypt(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        self.encrypt_in_place(&mut out);
        out
    }

    /// Decipher `data` into a new vector and advance the cipher state.
    pub fn decrypt(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        self.decrypt_in_place(&mut out);
        out
    }
}

impl Drop for SessionCipher {
    fn drop(&mut self) {
        self.previous_plain.zeroize();
        self.position.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hexutil::{decode, encode};

    #[test]
    fn startup_known_vector_and_roundtrip() {
        assert_eq!(encode(&startup_encrypt_default(b"hello")), "29ba55c196");
        assert_eq!(startup_decrypt_default(&decode("29ba55c196")), b"hello");
        for size in [0usize, 1, 15, 16, 17, 32, 34, 255, 1024] {
            let raw: Vec<u8> = (0..size).map(|i| (i * 37 + 5) as u8).collect();
            assert_eq!(startup_decrypt_default(&startup_encrypt_default(&raw)), raw);
        }
    }

    #[test]
    fn session_known_vector_and_state() {
        let mut c = SessionCipher::new(&STARTUP_KEY).unwrap();
        assert_eq!(encode(&c.encrypt(b"hello")), "297b88a8cb");
        assert_eq!(c.position, 5);
        assert_eq!(c.previous_plain, b'o');
    }

    #[test]
    fn session_state_crosses_packet_boundaries() {
        let key: Vec<u8> = (0..29u8).collect();
        let raw: Vec<u8> = (0..256u16).map(|i| i as u8).cycle().take(768).collect();
        let mut c = SessionCipher::new(&key).unwrap();
        let mut encoded = c.encrypt(&raw[..7]);
        encoded.extend(c.encrypt(&raw[7..91]));
        encoded.extend(c.encrypt(&raw[91..]));
        assert_eq!(encoded, SessionCipher::new(&key).unwrap().encrypt(&raw));
        let mut d = SessionCipher::new(&key).unwrap();
        let mut decoded = d.decrypt(&encoded[..33]);
        decoded.extend(d.decrypt(&encoded[33..]));
        assert_eq!(decoded, raw);
    }
}

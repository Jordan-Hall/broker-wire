//! Message reassembly across fragmented frames.
//!
//! Fragments of one message share a sequence number; the message is complete on
//! the frame carrying the FINAL flag. The single-buffer assumption (one pending
//! message per sequence, command may not change mid-message) is deliberate.

use std::collections::HashMap;

use crate::error::{ProtocolError, Result};
use crate::frame::{FINAL, Frame};

/// Default cap on one reassembled message payload: 64 MiB.
pub const MAX_MESSAGE: usize = 64 * 1024 * 1024;
/// Default cap on simultaneously unfinished (fragmented) messages.
pub const MAX_PENDING: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
/// A complete reassembled message.
pub struct Message {
    /// Command byte shared by all fragments.
    pub command: u8,
    /// Sequence number shared by all fragments.
    pub sequence: u16,
    /// Concatenated plaintext payload of all fragments.
    pub payload: Vec<u8>,
    /// Number of frames that made up the message.
    pub fragments: usize,
}

/// Stateful reassembler that joins fragmented frames into messages.
///
/// Frames are keyed by sequence number; interleaved messages with different
/// sequences are tracked independently.
///
/// `Debug` prints the limits and counts only, not buffered payloads.
pub struct Reassembler {
    max_message: usize,
    max_pending: usize,
    pending: HashMap<u16, (u8, Vec<u8>, usize)>,
}

impl std::fmt::Debug for Reassembler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reassembler")
            .field("max_message", &self.max_message)
            .field("max_pending", &self.max_pending)
            .field("pending_messages", &self.pending.len())
            .field("buffered_len", &self.buffered_len())
            .finish()
    }
}

impl Default for Reassembler {
    fn default() -> Self {
        Reassembler::new(MAX_MESSAGE, MAX_PENDING)
    }
}

impl Reassembler {
    /// Create a reassembler with the given per-message byte limit and limit on
    /// concurrently pending messages.
    pub fn new(max_message: usize, max_pending: usize) -> Self {
        Reassembler {
            max_message,
            max_pending,
            pending: HashMap::new(),
        }
    }

    /// Push a frame together with its already-deciphered payload. Returns the
    /// complete message when the FINAL frame arrives.
    ///
    /// # Errors
    ///
    /// Returns an error if the message would exceed the size limit, the
    /// command changes within a sequence, or too many messages are pending.
    pub fn push(&mut self, frame: &Frame, plain_payload: &[u8]) -> Result<Option<Message>> {
        if self.pending.is_empty() && frame.flags & FINAL != 0 {
            if plain_payload.len() > self.max_message {
                return Err(ProtocolError::new(
                    "reassembled message exceeds configured size limit",
                ));
            }
            return Ok(Some(Message {
                command: frame.command,
                sequence: frame.sequence,
                payload: plain_payload.to_vec(),
                fragments: 1,
            }));
        }
        self.push_slow(frame, plain_payload)
    }

    /// Zero-copy variant of [`Self::push`] that takes ownership of `plain_payload`.
    ///
    /// # Errors
    ///
    /// Same as [`Self::push`].
    pub fn push_owned(&mut self, frame: &Frame, plain_payload: Vec<u8>) -> Result<Option<Message>> {
        if self.pending.is_empty() {
            if plain_payload.len() > self.max_message {
                return Err(ProtocolError::new(
                    "reassembled message exceeds configured size limit",
                ));
            }
            if frame.flags & FINAL != 0 {
                return Ok(Some(Message {
                    command: frame.command,
                    sequence: frame.sequence,
                    payload: plain_payload,
                    fragments: 1,
                }));
            }
            if self.max_pending == 0 {
                return Err(ProtocolError::new("too many pending fragmented messages"));
            }
            self.pending
                .insert(frame.sequence, (frame.command, plain_payload, 1));
            return Ok(None);
        }
        if !self.pending.contains_key(&frame.sequence) {
            if plain_payload.len() > self.max_message {
                return Err(ProtocolError::new(
                    "reassembled message exceeds configured size limit",
                ));
            }
            if frame.flags & FINAL != 0 {
                return Ok(Some(Message {
                    command: frame.command,
                    sequence: frame.sequence,
                    payload: plain_payload,
                    fragments: 1,
                }));
            }
            if self.pending.len() >= self.max_pending {
                return Err(ProtocolError::new("too many pending fragmented messages"));
            }
            self.pending
                .insert(frame.sequence, (frame.command, plain_payload, 1));
            return Ok(None);
        }
        self.push_slow(frame, &plain_payload)
    }

    fn push_slow(&mut self, frame: &Frame, plain_payload: &[u8]) -> Result<Option<Message>> {
        use std::collections::hash_map::Entry;
        let pending_len = self.pending.len();
        match self.pending.entry(frame.sequence) {
            Entry::Occupied(mut entry) => {
                let (command, payload, count) = entry.get_mut();
                if *command != frame.command {
                    return Err(ProtocolError::new(
                        "command changed within a fragmented message",
                    ));
                }
                if payload.len() + plain_payload.len() > self.max_message {
                    return Err(ProtocolError::new(
                        "reassembled message exceeds configured size limit",
                    ));
                }
                payload.extend_from_slice(plain_payload);
                *count += 1;
                if frame.flags & FINAL != 0 {
                    let (command, payload, fragments) = entry.remove();
                    Ok(Some(Message {
                        command,
                        sequence: frame.sequence,
                        payload,
                        fragments,
                    }))
                } else {
                    Ok(None)
                }
            }
            Entry::Vacant(entry) => {
                if plain_payload.len() > self.max_message {
                    return Err(ProtocolError::new(
                        "reassembled message exceeds configured size limit",
                    ));
                }
                if frame.flags & FINAL != 0 {
                    Ok(Some(Message {
                        command: frame.command,
                        sequence: frame.sequence,
                        payload: plain_payload.to_vec(),
                        fragments: 1,
                    }))
                } else {
                    if pending_len >= self.max_pending {
                        return Err(ProtocolError::new("too many pending fragmented messages"));
                    }
                    entry.insert((frame.command, plain_payload.to_vec(), 1));
                    Ok(None)
                }
            }
        }
    }

    /// Plaintext bytes retained by all unfinished messages.
    pub fn buffered_len(&self) -> usize {
        self.pending
            .values()
            .map(|(_, payload, _)| payload.len())
            .sum()
    }

    /// Check that no fragmented message is left unfinished.
    ///
    /// # Errors
    ///
    /// Returns an error naming the number of pending messages that never
    /// received a FINAL frame.
    pub fn finish(&self) -> Result<()> {
        if !self.pending.is_empty() {
            return Err(ProtocolError::new(format!(
                "{} fragmented messages have no final frame",
                self.pending.len()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(command: u8, sequence: u16, flags: u16, payload: &[u8]) -> Frame {
        Frame::new(command, sequence, flags, payload.to_vec())
    }

    #[test]
    fn reassembles_and_interleaves() {
        let mut a = Reassembler::default();
        assert_eq!(a.push(&frame(12, 1, 0, b"a"), b"a").unwrap(), None);
        assert_eq!(
            a.push(&frame(10, 2, FINAL, b""), b"").unwrap(),
            Some(Message {
                command: 10,
                sequence: 2,
                payload: vec![],
                fragments: 1
            })
        );
        assert_eq!(a.push(&frame(12, 1, 0, b"b"), b"b").unwrap(), None);
        assert_eq!(
            a.push(&frame(12, 1, FINAL, b"c"), b"c").unwrap(),
            Some(Message {
                command: 12,
                sequence: 1,
                payload: b"abc".to_vec(),
                fragments: 3
            })
        );
        a.finish().unwrap();
    }

    #[test]
    fn size_limits_enforced() {
        let mut a = Reassembler::new(2, MAX_PENDING);
        a.push(&frame(12, 1, 0, b"a"), b"a").unwrap();
        assert!(a.push(&frame(10, 1, FINAL, b"b"), b"b").is_err()); // command changed
        assert!(a.push(&frame(12, 1, FINAL, b"bc"), b"bc").is_err()); // exceeds max
    }
    #[test]
    fn buffered_length_tracks_all_pending_messages_and_drains_finalized_bytes() {
        let mut messages = Reassembler::new(16, 16);
        messages.push(&frame(101, 1, 0, b"abc"), b"abc").unwrap();
        messages.push(&frame(102, 2, 0, b"de"), b"de").unwrap();
        assert_eq!(messages.buffered_len(), 5);
        let complete = messages
            .push(&frame(101, 1, FINAL, b"f"), b"f")
            .unwrap()
            .unwrap();
        assert_eq!(complete.payload, b"abcf");
        assert_eq!(messages.buffered_len(), 2);
        messages.push(&frame(102, 2, FINAL, b""), b"").unwrap();
        assert_eq!(messages.buffered_len(), 0);
        messages.finish().unwrap();
    }
}

//! Wire application framing.
//!
//! Header is 9 bytes, little-endian, `<B i H H>`:
//!
//! ```text
//! off0     u8    command    numeric command id (see `command` registry)
//! off1..4  i32   size       payload byte count — SIGNED; negative/oversized are rejected
//! off5..6  u16   sequence   per-message counter (fragments of one message share it)
//! off7..8  u16   flags      bit0 COMPRESSED (0x0001), bit1 FINAL (0x0002)
//! ```
//!
//! The final two header bytes are message flags, not a channel. The payload for
//! control/data commands is enciphered by the session layer; this module handles
//! only the framing, which is cipher-independent.

use crate::error::{ProtocolError, Result};

/// Size in bytes of the fixed frame header (`<B i H H>`).
pub const HEADER_LEN: usize = 9;

/// Header flag bit 0 (`0x0001`): the payload is wrapped in the LZO1X size
/// envelope handled by [`crate::compression`].
pub const COMPRESSED: u16 = 0x0001;
/// Header flag bit 1 (`0x0002`): this frame is the last fragment of its
/// message. Fragments of one message share a sequence number.
pub const FINAL: u16 = 0x0002;

/// Default maximum single-frame payload the parser accepts: 16 MiB.
pub const MAX_PAYLOAD: usize = 16 * 1024 * 1024;

/// A selection of command ids, named for readability. Unknown ids are preserved
/// verbatim by the parser; this table is documentation, not a gate.
pub mod command {
    /// Hello (id 0): the first client request of the handshake.
    pub const HELLO: u8 = 0;
    /// Authentication (id 1): the authentication request and its reply.
    pub const AUTH: u8 = 1;
    /// Certificate continuation (id 2): signature and certificate sent when
    /// the server requires a client certificate.
    pub const CERT_CONTINUATION: u8 = 2;
    /// Ping (id 10): keep-alive.
    pub const PING: u8 = 10;
    /// Account state (id 12): the synchronization request and stream.
    pub const ACCOUNT_STATE: u8 = 12;
    /// Routing notification (id 32).
    pub const ROUTING_NOTIFICATION: u8 = 32;
    /// Live ticks (id 50): bit-packed live quote records.
    pub const LIVE_TICKS: u8 = 50;
    /// Market watch (id 51): market-watch snapshot quote records.
    pub const MARKET_WATCH: u8 = 51;
    /// Market depth (id 52): depth-of-market records.
    pub const MARKET_DEPTH: u8 = 52;
    /// Trade update (id 55): broker-pushed account, order and position changes.
    pub const TRADE_UPDATE: u8 = 55;
    /// Trade history (id 101): order and deal history requests and replies.
    pub const TRADE_HISTORY: u8 = 101;
    /// Quote history (id 102): bar and quote history requests and replies.
    pub const QUOTE_HISTORY: u8 = 102;
    /// Symbols (id 105).
    pub const SYMBOLS: u8 = 105;
    /// Password change (id 107).
    pub const PASSWORD_CHANGE: u8 = 107;
    /// Trade request (id 108): the signed trade request record.
    pub const TRADE_REQUEST: u8 = 108;
}

/// One wire frame: a command id, a sequence number, flags and a payload.
///
/// The payload length is not stored; it is the length of `payload` and is
/// written into the header by [`Frame::pack`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Numeric command id (see the [`command`](mod@command) registry). Unknown ids are
    /// preserved as-is.
    pub command: u8,
    /// Per-message counter; fragments of one message share it.
    pub sequence: u16,
    /// Header flags: a bit set of [`COMPRESSED`] and [`FINAL`].
    pub flags: u16,
    /// Payload bytes exactly as carried on the wire (possibly enciphered or
    /// compressed; this module does not interpret them).
    pub payload: Vec<u8>,
}

impl Frame {
    /// Create a frame from its header fields and payload.
    pub fn new(command: u8, sequence: u16, flags: u16, payload: Vec<u8>) -> Self {
        Frame {
            command,
            sequence,
            flags,
            payload,
        }
    }

    /// Whether the [`FINAL`] flag is set.
    pub fn is_final(&self) -> bool {
        self.flags & FINAL != 0
    }

    /// Whether the [`COMPRESSED`] flag is set.
    pub fn is_compressed(&self) -> bool {
        self.flags & COMPRESSED != 0
    }

    /// Serialize the 9-byte header followed by the payload, in wire format.
    ///
    /// The payload length is written as a signed 32-bit integer, so payloads
    /// of 2 GiB or more cannot be represented.
    pub fn pack(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + self.payload.len());
        out.push(self.command);
        out.extend_from_slice(&(self.payload.len() as i32).to_le_bytes());
        out.extend_from_slice(&self.sequence.to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.payload);
        out
    }
}

/// Incremental frame parser. Tolerates header and payload arriving across reads,
/// and rejects a declared length that is negative or exceeds `max_payload`.
///
/// Bytes of an incomplete trailing frame are buffered until the rest arrives.
/// Call [`FrameParser::finish`] at end of stream to confirm that no partial
/// frame is left over.
pub struct FrameParser {
    max_payload: usize,
    buffer: Vec<u8>,
}

impl Default for FrameParser {
    fn default() -> Self {
        FrameParser::new(MAX_PAYLOAD)
    }
}

impl std::fmt::Debug for FrameParser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameParser")
            .field("max_payload", &self.max_payload)
            .field("buffered", &self.buffer.len())
            .finish_non_exhaustive()
    }
}

impl FrameParser {
    /// Create a parser that rejects any frame declaring a payload longer than
    /// `max_payload` bytes. [`FrameParser::default`] uses [`MAX_PAYLOAD`].
    pub fn new(max_payload: usize) -> Self {
        FrameParser {
            max_payload,
            buffer: Vec::new(),
        }
    }

    /// Feed received bytes; return every complete frame now available.
    ///
    /// Data may split a frame anywhere; the unfinished remainder is buffered
    /// for the next call.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when a header declares a negative payload
    /// length or one larger than the parser's `max_payload`.
    pub fn feed(&mut self, data: &[u8]) -> Result<Vec<Frame>> {
        let mut frames = Vec::new();
        if self.buffer.is_empty() {
            let mut consumed = 0usize;
            while data.len() - consumed >= HEADER_LEN {
                let h = &data[consumed..consumed + HEADER_LEN];
                let command = h[0];
                let size = i32::from_le_bytes([h[1], h[2], h[3], h[4]]);
                let sequence = u16::from_le_bytes([h[5], h[6]]);
                let flags = u16::from_le_bytes([h[7], h[8]]);
                if size < 0 || size as usize > self.max_payload {
                    return Err(ProtocolError::new(format!("invalid payload length {size}")));
                }
                let size = size as usize;
                let end = consumed + HEADER_LEN + size;
                if data.len() < end {
                    break;
                }
                frames.push(Frame {
                    command,
                    sequence,
                    flags,
                    payload: data[consumed + HEADER_LEN..end].to_vec(),
                });
                consumed = end;
            }
            if consumed < data.len() {
                self.buffer.extend_from_slice(&data[consumed..]);
            }
            return Ok(frames);
        }

        self.buffer.extend_from_slice(data);
        let mut consumed = 0usize;
        while self.buffer.len() - consumed >= HEADER_LEN {
            let h = &self.buffer[consumed..consumed + HEADER_LEN];
            let command = h[0];
            let size = i32::from_le_bytes([h[1], h[2], h[3], h[4]]);
            let sequence = u16::from_le_bytes([h[5], h[6]]);
            let flags = u16::from_le_bytes([h[7], h[8]]);
            if size < 0 || size as usize > self.max_payload {
                return Err(ProtocolError::new(format!("invalid payload length {size}")));
            }
            let size = size as usize;
            let end = consumed + HEADER_LEN + size;
            if self.buffer.len() < end {
                break;
            }
            let payload = self.buffer[consumed + HEADER_LEN..end].to_vec();
            frames.push(Frame {
                command,
                sequence,
                flags,
                payload,
            });
            consumed = end;
        }
        if consumed == self.buffer.len() {
            self.buffer.clear();
            if self.buffer.capacity() > 64 * 1024 {
                self.buffer.shrink_to(64 * 1024);
            }
        } else if consumed > 0 {
            self.buffer.drain(..consumed);
        }
        Ok(frames)
    }

    /// Assert the stream ended on a frame boundary (no dangling partial frame).
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] when buffered bytes of an incomplete frame
    /// remain.
    pub fn finish(&self) -> Result<()> {
        if !self.buffer.is_empty() {
            return Err(ProtocolError::new(format!(
                "stream ends with {} incomplete frame bytes",
                self.buffer.len()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_layout_known_vector() {
        let f = Frame::new(0x32, 0x1234, 2, b"abc".to_vec());
        assert_eq!(
            crate::hexutil::encode(&f.pack()),
            "320300000034120200616263"
        );
        assert_eq!(HEADER_LEN, 9);
    }

    #[test]
    fn incremental_parser_reassembles_across_arbitrary_reads() {
        let frames: Vec<Frame> = (0..100u16)
            .map(|i| Frame::new(i as u8, i.wrapping_mul(7), 2, (0..i as u8).collect()))
            .collect();
        let mut raw = Vec::new();
        for f in &frames {
            raw.extend(f.pack());
        }
        let mut parser = FrameParser::default();
        let mut found = Vec::new();
        let mut off = 0;
        let mut step = 1usize;
        while off < raw.len() {
            let n = ((step * 7 + 3) % 29) + 1;
            step += 1;
            let end = (off + n).min(raw.len());
            found.extend(parser.feed(&raw[off..end]).unwrap());
            off = end;
        }
        parser.finish().unwrap();
        assert_eq!(found, frames);
    }

    #[test]
    fn rejects_invalid_lengths_and_dangling_bytes() {
        for size in [-1i32, (MAX_PAYLOAD as i32).wrapping_add(1)] {
            let mut hdr = vec![1u8];
            hdr.extend_from_slice(&size.to_le_bytes());
            hdr.extend_from_slice(&0u16.to_le_bytes());
            hdr.extend_from_slice(&2u16.to_le_bytes());
            assert!(FrameParser::default().feed(&hdr).is_err());
        }
        let mut parser = FrameParser::default();
        parser.feed(b"\x00\x01").unwrap();
        assert!(parser.finish().is_err());
    }
}

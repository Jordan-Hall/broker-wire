//! TCP/TLS framing for FIX. Splits an inbound byte stream into complete FIX
//! messages using the 9=BodyLength field, so a message is only yielded once all
//! of its bytes have arrived. The actual socket (std::net::TcpStream or a TLS
//! wrapper) is supplied by the caller; this keeps the engine transport-agnostic
//! and unit-testable without a network.

use crate::message::{Message, SOH};

/// Incremental byte-stream framer that extracts complete FIX messages using
/// `9=BodyLength`.
#[derive(Debug, Default)]
pub struct FixFramer {
    buf: Vec<u8>,
}

impl FixFramer {
    /// Create an empty framer.
    pub fn new() -> Self {
        FixFramer { buf: Vec::new() }
    }

    /// Append newly received bytes to the internal buffer.
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Pull the next complete FIX message as raw bytes, or `None` if incomplete.
    ///
    /// A FIX message is `8=..SOH 9=<len>SOH <len bytes of body> 10=NNN SOH`.
    pub fn next_raw(&mut self) -> Option<Vec<u8>> {
        // need "9=" field to know body length
        let nine = find(&self.buf, b"9=")?;
        // value of tag 9 runs until the next SOH
        let val_start = nine + 2;
        let soh_after_9 = self.buf[val_start..].iter().position(|&b| b == SOH)? + val_start;
        let body_len: usize = std::str::from_utf8(&self.buf[val_start..soh_after_9])
            .ok()?
            .parse()
            .ok()?;
        // body starts right after that SOH; then trailer "10=NNN" + SOH (7 bytes)
        let body_start = soh_after_9 + 1;
        let trailer_len = 7; // "10=" + 3 digits + SOH
        let total = body_start + body_len + trailer_len;
        if self.buf.len() < total {
            return None;
        }
        let raw = self.buf[..total].to_vec();
        self.buf.drain(..total);
        Some(raw)
    }

    /// Pull and decode the next complete FIX [`Message`], returning `None` if
    /// no complete message is buffered or if decoding fails.
    pub fn next_message(&mut self) -> Option<Message> {
        self.next_raw().and_then(|r| Message::decode(&r).ok())
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

// ---- Blocking transport, generic over any Read+Write (TCP or TLS) ----
use std::io::{Read, Write};
use std::net::TcpStream;

/// A blocking FIX connection over any stream: owns the stream + inbound framer.
/// `TcpStream` for plaintext; a rustls/native-tls stream for TLS — same API.
///
/// Its `Debug` output reports only the buffered inbound byte count.
pub struct FixConn<S: Read + Write> {
    stream: S,
    framer: FixFramer,
}

impl<S: Read + Write> std::fmt::Debug for FixConn<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixConn")
            .field("buffered_bytes", &self.framer.buf.len())
            .finish_non_exhaustive()
    }
}

impl<S: Read + Write> FixConn<S> {
    /// Wrap an already-connected `Read + Write` stream with a fresh [`FixFramer`].
    pub fn from_stream(stream: S) -> Self {
        FixConn {
            stream,
            framer: FixFramer::new(),
        }
    }

    /// Write all bytes of an encoded FIX message to the underlying stream.
    ///
    /// # Errors
    ///
    /// Returns any [`std::io::Error`] from writing to the stream.
    pub fn send(&mut self, raw: &[u8]) -> std::io::Result<()> {
        self.stream.write_all(raw)
    }

    /// Block until the next complete FIX message arrives (or the peer closes).
    ///
    /// # Errors
    ///
    /// Returns any [`std::io::Error`] from reading the stream.
    pub fn recv(&mut self) -> std::io::Result<Option<Message>> {
        loop {
            if let Some(m) = self.framer.next_message() {
                return Ok(Some(m));
            }
            let mut buf = [0u8; 4096];
            let n = self.stream.read(&mut buf)?;
            if n == 0 {
                return Ok(None); // peer closed
            }
            self.framer.push(&buf[..n]);
        }
    }
}

/// Convenience alias + TCP connect for the common plaintext case.
pub type TcpFixConn = FixConn<TcpStream>;

impl FixConn<TcpStream> {
    /// Open a plaintext TCP connection to `addr` with `TCP_NODELAY` enabled.
    ///
    /// # Errors
    ///
    /// Returns any [`std::io::Error`] from [`TcpStream::connect`].
    pub fn connect(addr: &str) -> std::io::Result<Self> {
        let stream = TcpStream::connect(addr)?;
        stream.set_nodelay(true).ok();
        Ok(FixConn {
            stream,
            framer: FixFramer::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FixVersion, Session};

    #[test]
    fn frames_split_and_partial_reads() {
        let mut s = Session::new(FixVersion::Fix44, "C", "B", 30);
        let a = s.logon(None, None);
        let b = s.heartbeat(None);
        let mut fr = FixFramer::new();
        // push logon split across two reads
        fr.push(&a[..10]);
        assert!(fr.next_raw().is_none());
        fr.push(&a[10..]);
        let m1 = fr.next_message().unwrap();
        assert_eq!(m1.msg_type(), Some("A"));
        // two messages in one read
        fr.push(&b);
        let m2 = fr.next_message().unwrap();
        assert_eq!(m2.msg_type(), Some("0"));
        assert!(fr.next_raw().is_none());
    }
}

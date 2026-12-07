//! Bounded TCP framing. Authentication and session state live in `Session`.

use broker_wire_codec::error::{ProtocolError, Result};
use broker_wire_codec::frame::{Frame, FrameParser, HEADER_LEN};
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// Default per-operation socket read and write timeout (20 seconds).
pub const IO_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The most the account synchronization may take while bytes keep arriving.
pub const SYNC_LIMIT: Duration = Duration::from_secs(150);
const MAX_PAYLOAD: usize = 4 * 1024 * 1024;

/// Framed blocking TCP connection with bounded payload parsing and per-read
/// timeouts.
///
/// Its `Debug` output reports only the peer address (if available), queued
/// frame count, and sequence counter.
pub struct Connection {
    socket: TcpStream,
    parser: FrameParser,
    pending: VecDeque<Frame>,
    buffer: Vec<u8>,
    sequence: u16,
    last_read_timeout: Option<Duration>,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("peer_addr", &self.socket.peer_addr().ok())
            .field("pending_frames", &self.pending.len())
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

impl Connection {
    /// Resolve `address` and open a TCP connection with `TCP_NODELAY` and
    /// [`IO_TIMEOUT`] read/write timeouts.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if resolution produces no addresses,
    /// connecting fails or times out, or configuring socket options fails.
    pub fn connect(address: impl ToSocketAddrs) -> Result<Self> {
        broker_wire_codec::ensure_live_allowed();
        let targets = address
            .to_socket_addrs()
            .map_err(|e| ProtocolError::new(format!("address: {e}")))?
            .collect::<Vec<_>>();
        let attempt_timeout = if targets.len() > 1 {
            Duration::from_secs(3)
        } else {
            CONNECT_TIMEOUT
        };
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let mut last_error = ProtocolError::new("address resolved to nothing");
        for target in targets {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            match TcpStream::connect_timeout(&target, remaining.min(attempt_timeout)) {
                Ok(socket) => {
                    socket
                        .set_read_timeout(Some(IO_TIMEOUT))
                        .map_err(|e| ProtocolError::new(e.to_string()))?;
                    socket
                        .set_write_timeout(Some(IO_TIMEOUT))
                        .map_err(|e| ProtocolError::new(e.to_string()))?;
                    socket
                        .set_nodelay(true)
                        .map_err(|e| ProtocolError::new(e.to_string()))?;
                    return Ok(Self {
                        socket,
                        parser: FrameParser::new(MAX_PAYLOAD),
                        pending: VecDeque::new(),
                        buffer: vec![0; 16 * 1024],
                        sequence: 1,
                        last_read_timeout: Some(IO_TIMEOUT),
                    });
                }
                Err(error) => last_error = ProtocolError::new(format!("connect: {error}")),
            }
        }
        Err(last_error)
    }

    /// Return the remote socket address of the connected peer.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if querying the socket peer address fails.
    pub fn peer_addr(&self) -> Result<SocketAddr> {
        self.socket
            .peer_addr()
            .map_err(|e| ProtocolError::new(format!("peer address: {e}")))
    }

    pub(crate) fn next_sequence(&mut self) -> u16 {
        let current = self.sequence;
        self.sequence = current.wrapping_add(1).max(1);
        current
    }

    /// Serialize and write a complete [`Frame`] to the TCP stream.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] on a socket write error.
    pub fn send(&mut self, frame: &Frame) -> Result<()> {
        let total = HEADER_LEN + frame.payload.len();
        if total <= 256 {
            let mut buf = [0u8; 256];
            buf[0] = frame.command;
            buf[1..5].copy_from_slice(&(frame.payload.len() as i32).to_le_bytes());
            buf[5..7].copy_from_slice(&frame.sequence.to_le_bytes());
            buf[7..9].copy_from_slice(&frame.flags.to_le_bytes());
            buf[HEADER_LEN..total].copy_from_slice(&frame.payload);
            self.socket
                .write_all(&buf[..total])
                .map_err(|e| ProtocolError::new(format!("write: {e}")))
        } else {
            self.socket
                .write_all(&frame.pack())
                .map_err(|e| ProtocolError::new(format!("write: {e}")))
        }
    }

    /// Read and return the next complete [`Frame`], waiting at most
    /// [`IO_TIMEOUT`].
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if the timeout expires, the peer closes the
    /// connection, a socket I/O error occurs, or frame parsing fails.
    pub fn next_frame(&mut self) -> Result<Frame> {
        self.frame_before(Instant::now() + IO_TIMEOUT)
    }

    pub(crate) fn frame_before(&mut self, deadline: Instant) -> Result<Frame> {
        self.poll_frame(deadline)?
            .ok_or_else(|| ProtocolError::new("receive deadline exceeded"))
    }

    pub(crate) fn poll_frame(&mut self, deadline: Instant) -> Result<Option<Frame>> {
        loop {
            if let Some(frame) = self.pending.pop_front() {
                return Ok(Some(frame));
            }
            let Some(remaining) = deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
            else {
                return Ok(None);
            };
            if !self.read_some(remaining)? {
                return Ok(None);
            }
        }
    }

    /// The next frame, waiting while the broker keeps sending: the wait runs
    /// out after `idle` with no bytes at all, or at `limit` whatever arrives.
    /// A large reply on a slow link (the account synchronization is about
    /// 160 KB) arrives steadily but slowly; a fixed deadline cut it off at 20 s
    /// on every attempt, so a phone on a weak signal never connected.
    pub(crate) fn frame_while_sending(&mut self, idle: Duration, limit: Instant) -> Result<Frame> {
        let mut quiet_until = Instant::now() + idle;
        loop {
            if let Some(frame) = self.pending.pop_front() {
                return Ok(frame);
            }
            let Some(remaining) = quiet_until
                .min(limit)
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
            else {
                return Err(ProtocolError::new("receive deadline exceeded"));
            };
            if self.read_some(remaining)? {
                quiet_until = Instant::now() + idle;
            }
        }
    }

    /// One read of whatever the broker has sent, waiting up to `within`.
    /// False when nothing came in that time.
    fn read_some(&mut self, within: Duration) -> Result<bool> {
        let deadline = Instant::now() + within;
        let read = loop {
            let Some(remaining) = deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
            else {
                return Ok(false);
            };
            let timeout_ms = Duration::from_millis(remaining.as_millis().max(1) as u64);
            if self.last_read_timeout != Some(timeout_ms) {
                self.socket
                    .set_read_timeout(Some(timeout_ms))
                    .map_err(|e| ProtocolError::new(e.to_string()))?;
                self.last_read_timeout = Some(timeout_ms);
            }
            match self.socket.read(&mut self.buffer) {
                Ok(read) => break read,
                // On Android/Linux, signals (e.g. ART GC) interrupt blocking
                // socket reads with EINTR; retry while our wait budget remains
                // instead of tearing down a healthy broker connection.
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    return Ok(false);
                }
                Err(error) => return Err(ProtocolError::new(format!("read: {error}"))),
            }
        };
        if read == 0 {
            return Err(ProtocolError::new("server closed the connection"));
        }
        self.pending.extend(self.parser.feed(&self.buffer[..read])?);
        Ok(true)
    }

    pub(crate) fn startup_reply(&mut self, command: u8, sequence: u16) -> Result<Vec<u8>> {
        let frame = self.next_frame()?;
        if frame.command != command
            || frame.sequence != sequence
            || !frame.is_final()
            || frame.is_compressed()
        {
            return Err(ProtocolError::new("unexpected authentication reply frame"));
        }
        Ok(broker_wire_codec::cipher::startup_decrypt_default(
            &frame.payload,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A reply that keeps arriving, slowly, for longer than the idle window
    /// is read whole; a server that stops sending is given up on.
    #[test]
    fn a_slow_steady_reply_is_waited_for_and_a_silent_one_is_not() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let bytes = Frame::new(1, 7, broker_wire_codec::frame::FINAL, vec![5; 600]).pack();
        let server = std::thread::spawn(move || {
            let (mut slow, _) = listener.accept().unwrap();
            let _ = slow.set_nodelay(true);
            for chunk in bytes.chunks(60) {
                std::thread::sleep(Duration::from_millis(65));
                slow.write_all(chunk).unwrap();
            }
            let (silent, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(900));
            drop((slow, silent));
        });
        let idle = Duration::from_millis(300);
        let mut connection = Connection::connect(address).unwrap();
        let started = Instant::now();
        let frame = connection
            .frame_while_sending(idle, Instant::now() + Duration::from_secs(5))
            .unwrap();
        assert_eq!(frame.payload.len(), 600);
        assert!(
            started.elapsed() > idle * 2,
            "the reply took longer than one idle window"
        );
        let mut silent = Connection::connect(address).unwrap();
        let error = silent
            .frame_while_sending(idle, Instant::now() + Duration::from_secs(5))
            .unwrap_err();
        assert!(error.to_string().contains("deadline exceeded"));
        server.join().unwrap();
    }
}

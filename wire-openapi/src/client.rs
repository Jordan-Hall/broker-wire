//! Open API client transport: a blocking connection over any `Read + Write`
//! stream (TCP or TLS) using 4-byte length-prefix framing, plus a client that
//! runs the auth sequence (application -> account), subscribes to spots, sends
//! orders, and surfaces inbound `ProtoMessage` frames.
//!
//! In production the stream is TLS (port 5035). The run-loop is tested over
//! plaintext TCP against a local loopback acceptor.

use crate::message::{Framer, ProtoMessage};
use crate::{marketdata, order};
use std::fmt;
use std::io::{Read, Write};
use std::net::TcpStream;

/// A blocking Open API connection over any `Read + Write` stream.
///
/// Owns the stream and an inbound [`Framer`]. Outbound messages are written
/// with the 4-byte big-endian length prefix; inbound bytes are accumulated
/// until a whole frame is available. TLS is supplied by the caller by passing a
/// TLS stream to [`Conn::from_stream`].
pub struct Conn<S: Read + Write> {
    stream: S,
    framer: Framer,
}

impl<S: Read + Write> fmt::Debug for Conn<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Conn")
            .field("framer", &self.framer)
            .finish_non_exhaustive()
    }
}

impl<S: Read + Write> Conn<S> {
    /// Wrap an already connected stream (plain TCP, TLS or an in-memory test double).
    pub fn from_stream(stream: S) -> Self {
        Conn {
            stream,
            framer: Framer::new(),
        }
    }
    /// Frame and write one message to the stream.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from writing to the stream. On error part of the frame
    /// may already have been written.
    pub fn send(&mut self, pm: &ProtoMessage) -> std::io::Result<()> {
        self.stream.write_all(&pm.encode_framed())
    }
    /// Block until the next complete message arrives.
    ///
    /// Returns `Ok(None)` when the peer has closed the stream (end of input). Frames
    /// that arrive in the same read are returned one per call. A frame whose body is
    /// not a valid `ProtoMessage` is discarded and skipped.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from reading the stream, including timeouts if the
    /// stream has a read timeout set.
    pub fn recv(&mut self) -> std::io::Result<Option<ProtoMessage>> {
        loop {
            if let Some(m) = self.framer.next() {
                return Ok(Some(m));
            }
            let mut buf = [0u8; 4096];
            let n = self.stream.read(&mut buf)?;
            if n == 0 {
                return Ok(None);
            }
            self.framer.push(&buf[..n]);
        }
    }
}

/// A [`Conn`] over a plain [`std::net::TcpStream`].
pub type TcpConn = Conn<TcpStream>;
impl Conn<TcpStream> {
    /// Open a plain TCP connection to `addr` (for example `host:port`).
    ///
    /// TCP_NODELAY is requested on a best-effort basis. The stream is not
    /// encrypted: for TLS, establish the TLS stream yourself and use
    /// [`Conn::from_stream`].
    ///
    /// # Errors
    ///
    /// Returns the I/O error from resolving or connecting to `addr`.
    pub fn connect(addr: &str) -> std::io::Result<Self> {
        let s = TcpStream::connect(addr)?;
        s.set_nodelay(true).ok();
        Ok(Conn {
            stream: s,
            framer: Framer::new(),
        })
    }
}

/// Open API client bound to one trading account.
///
/// Wraps a [`Conn`] and the account's `ctidTraderAccountId`. Each helper
/// builds the matching request and sends it; responses are read with
/// [`OpenApiClient::pump`] and are not correlated automatically.
pub struct OpenApiClient<S: Read + Write> {
    /// The framed connection used for all traffic.
    pub conn: Conn<S>,
    /// The `ctidTraderAccountId` stamped onto account-scoped requests.
    pub ctid: i64,
}

impl<S: Read + Write> fmt::Debug for OpenApiClient<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenApiClient")
            .field("ctid", &self.ctid)
            .field("conn", &self.conn)
            .finish()
    }
}

impl<S: Read + Write> OpenApiClient<S> {
    /// Create a client for the account `ctid` over `conn`. Nothing is sent.
    pub fn new(conn: Conn<S>, ctid: i64) -> Self {
        OpenApiClient { conn, ctid }
    }

    /// Send an `ApplicationAuthReq` (2100) with the application's credentials.
    ///
    /// This is the first step of the sequence; account authorization follows with
    /// [`OpenApiClient::account_auth`].
    ///
    /// # Errors
    ///
    /// Returns any I/O error from writing to the connection.
    pub fn application_auth(
        &mut self,
        client_id: &str,
        client_secret: &str,
    ) -> std::io::Result<()> {
        self.conn
            .send(&order::application_auth(client_id, client_secret))
    }
    /// Send an `AccountAuthReq` (2102) for this client's account with `access_token`.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from writing to the connection.
    pub fn account_auth(&mut self, access_token: &str) -> std::io::Result<()> {
        self.conn
            .send(&order::account_auth(self.ctid, access_token))
    }
    /// Send a `SubscribeSpotsReq` (2127) for the given symbol IDs.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from writing to the connection.
    pub fn subscribe_spots(&mut self, symbol_ids: &[i64]) -> std::io::Result<()> {
        self.conn
            .send(&marketdata::subscribe_spots(self.ctid, symbol_ids))
    }
    /// Send a `NewOrderReq` (2106). The order's `ctid_trader_account_id` is
    /// overwritten with this client's account ID before encoding.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from writing to the connection.
    pub fn new_order(&mut self, mut o: order::NewOrder) -> std::io::Result<()> {
        o.ctid_trader_account_id = self.ctid;
        self.conn.send(&o.encode())
    }
    /// Send a `CancelOrderReq` (2108) for `order_id`.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from writing to the connection.
    pub fn cancel_order(&mut self, order_id: i64) -> std::io::Result<()> {
        self.conn.send(&order::cancel_order(self.ctid, order_id))
    }
    /// Send a `ClosePositionReq` (2111). A `volume` smaller than the position's
    /// closes part of it; the full volume closes it. Volume is in broker volume
    /// units.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from writing to the connection.
    pub fn close_position(&mut self, position_id: i64, volume: i64) -> std::io::Result<()> {
        self.conn
            .send(&order::close_position(self.ctid, position_id, volume))
    }
    /// Read one inbound `ProtoMessage` (execution event, spot event, auth
    /// response, ...).
    ///
    /// Returns `Ok(None)` when the peer has closed the connection.
    ///
    /// # Errors
    ///
    /// Returns any I/O error from reading the connection.
    pub fn pump(&mut self) -> std::io::Result<Option<ProtoMessage>> {
        self.conn.recv()
    }
}

//! Open API client transport: a blocking connection over any `Read + Write`
//! stream (TCP or TLS) using 4-byte length-prefix framing, plus a client that
//! runs the auth sequence (application -> account), subscribes to spots, sends
//! orders, and surfaces inbound `ProtoMessage` frames.
//!
//! In production the stream is TLS (port 5035). The run-loop is tested over
//! plaintext TCP against a local loopback acceptor.

use crate::message::{Framer, ProtoMessage};
use crate::{marketdata, order};
use std::io::{Read, Write};
use std::net::TcpStream;

pub struct Conn<S: Read + Write> {
    stream: S,
    framer: Framer,
}

impl<S: Read + Write> Conn<S> {
    pub fn from_stream(stream: S) -> Self {
        Conn {
            stream,
            framer: Framer::new(),
        }
    }
    pub fn send(&mut self, pm: &ProtoMessage) -> std::io::Result<()> {
        self.stream.write_all(&pm.encode_framed())
    }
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

pub type TcpConn = Conn<TcpStream>;
impl Conn<TcpStream> {
    pub fn connect(addr: &str) -> std::io::Result<Self> {
        let s = TcpStream::connect(addr)?;
        s.set_nodelay(true).ok();
        Ok(Conn {
            stream: s,
            framer: Framer::new(),
        })
    }
}

pub struct OpenApiClient<S: Read + Write> {
    pub conn: Conn<S>,
    pub ctid: i64,
}

impl<S: Read + Write> OpenApiClient<S> {
    pub fn new(conn: Conn<S>, ctid: i64) -> Self {
        OpenApiClient { conn, ctid }
    }

    pub fn application_auth(
        &mut self,
        client_id: &str,
        client_secret: &str,
    ) -> std::io::Result<()> {
        self.conn
            .send(&order::application_auth(client_id, client_secret))
    }
    pub fn account_auth(&mut self, access_token: &str) -> std::io::Result<()> {
        self.conn
            .send(&order::account_auth(self.ctid, access_token))
    }
    pub fn subscribe_spots(&mut self, symbol_ids: &[i64]) -> std::io::Result<()> {
        self.conn
            .send(&marketdata::subscribe_spots(self.ctid, symbol_ids))
    }
    pub fn new_order(&mut self, mut o: order::NewOrder) -> std::io::Result<()> {
        o.ctid_trader_account_id = self.ctid;
        self.conn.send(&o.encode())
    }
    pub fn cancel_order(&mut self, order_id: i64) -> std::io::Result<()> {
        self.conn.send(&order::cancel_order(self.ctid, order_id))
    }
    pub fn close_position(&mut self, position_id: i64, volume: i64) -> std::io::Result<()> {
        self.conn
            .send(&order::close_position(self.ctid, position_id, volume))
    }
    /// Read one inbound ProtoMessage (execution event, spot event, auth res, ...).
    pub fn pump(&mut self) -> std::io::Result<Option<ProtoMessage>> {
        self.conn.recv()
    }
}

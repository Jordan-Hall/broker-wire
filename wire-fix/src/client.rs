//! High-level FIX client: drives a FixConn with a Session — logon, admin
//! auto-replies (heartbeat to TestRequest), order helpers, and a pump loop that
//! surfaces application messages (ExecutionReports). Generic over the stream so
//! it runs over plaintext TCP or a TLS stream unchanged.

use crate::connector::FixConn;
use crate::message::Message;
use crate::order::{self, NewOrder, OrdType, Side};
use crate::session::Session;
use std::io::{Read, Write};

pub struct FixClient<S: Read + Write> {
    pub session: Session,
    pub conn: FixConn<S>,
}

impl<S: Read + Write> FixClient<S> {
    pub fn new(session: Session, conn: FixConn<S>) -> Self {
        FixClient { session, conn }
    }

    pub fn logon(&mut self, user: Option<&str>, pass: Option<&str>) -> std::io::Result<()> {
        let raw = self.session.logon(user, pass);
        self.conn.send(&raw)
    }

    pub fn send_order(&mut self, order: &NewOrder, transact_time: &str) -> std::io::Result<()> {
        let mut m = order.to_message(transact_time);
        let raw = self.session.encode(&mut m);
        self.conn.send(&raw)
    }

    pub fn cancel(
        &mut self,
        cl_ord_id: &str,
        orig: &str,
        symbol: &str,
        side: Side,
        tt: &str,
    ) -> std::io::Result<()> {
        let mut m = order::cancel(cl_ord_id, orig, symbol, side, tt);
        let raw = self.session.encode(&mut m);
        self.conn.send(&raw)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn replace(
        &mut self,
        cl_ord_id: &str,
        orig: &str,
        symbol: &str,
        side: Side,
        ord_type: OrdType,
        qty: f64,
        price: Option<f64>,
        stop: Option<f64>,
        tt: &str,
    ) -> std::io::Result<()> {
        let mut m = order::cancel_replace(
            cl_ord_id, orig, symbol, side, ord_type, qty, price, stop, tt,
        );
        let raw = self.session.encode(&mut m);
        self.conn.send(&raw)
    }

    /// Read one inbound message. Admin messages (TestRequest) are auto-answered
    /// and return None; application messages are returned for the caller.
    pub fn pump(&mut self) -> std::io::Result<Option<Message>> {
        match self.conn.recv()? {
            None => Ok(None),
            Some(m) => {
                // let the session update seqnums and build any admin reply
                let raw = self.raw_of(&m);
                if let Some(reply) = self.session.on_inbound(&raw) {
                    self.conn.send(&reply)?;
                    return Ok(None);
                }
                // surface non-admin (app) messages; swallow pure heartbeats
                match m.msg_type() {
                    // admin: Logon, Heartbeat, TestRequest, ResendRequest,
                    // SequenceReset, Logout — handled by the session, not surfaced.
                    Some("A") | Some("0") | Some("1") | Some("2") | Some("4") | Some("5") => {
                        Ok(None)
                    }
                    _ => Ok(Some(m)),
                }
            }
        }
    }

    fn raw_of(&self, m: &Message) -> Vec<u8> {
        // re-encode for on_inbound's decode (seqnum/admin handling only needs fields)
        m.encode(self.session.version.begin_string())
    }
}

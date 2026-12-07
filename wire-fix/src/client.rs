//! High-level FIX client: drives a FixConn with a Session — logon, admin
//! auto-replies (heartbeat to TestRequest), order helpers, and a pump loop that
//! surfaces application messages (ExecutionReports). Generic over the stream so
//! it runs over plaintext TCP or a TLS stream unchanged.

use crate::connector::FixConn;
use crate::message::Message;
use crate::order::{self, NewOrder, OrdType, Side};
use crate::session::Session;
use std::io::{Read, Write};

/// High-level blocking FIX client combining a [`Session`] and a [`FixConn`].
pub struct FixClient<S: Read + Write> {
    /// FIX session state (version, CompIDs, and sequence numbers).
    pub session: Session,
    /// Underlying framed transport connection.
    pub conn: FixConn<S>,
}

impl<S: Read + Write> std::fmt::Debug for FixClient<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixClient")
            .field("session", &self.session)
            .field("conn", &self.conn)
            .finish_non_exhaustive()
    }
}

impl<S: Read + Write> FixClient<S> {
    /// Construct a client from an existing [`Session`] and [`FixConn`].
    pub fn new(session: Session, conn: FixConn<S>) -> Self {
        FixClient { session, conn }
    }

    /// Encode and send a FIX Logon (`35=A`) message with optional credentials.
    ///
    /// # Errors
    ///
    /// Returns any [`std::io::Error`] from writing to the connection.
    pub fn logon(&mut self, user: Option<&str>, pass: Option<&str>) -> std::io::Result<()> {
        let raw = self.session.logon(user, pass);
        self.conn.send(&raw)
    }

    /// Encode and send a NewOrderSingle (`35=D`) built from `order` and `transact_time`.
    ///
    /// # Errors
    ///
    /// Returns any [`std::io::Error`] from writing to the connection.
    pub fn send_order(&mut self, order: &NewOrder, transact_time: &str) -> std::io::Result<()> {
        let mut m = order.to_message(transact_time);
        let raw = self.session.encode(&mut m);
        self.conn.send(&raw)
    }

    /// Encode and send an OrderCancelRequest (`35=F`) for `orig` with new
    /// client order ID `cl_ord_id` and transaction time `tt`.
    ///
    /// # Errors
    ///
    /// Returns any [`std::io::Error`] from writing to the connection.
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

    /// Encode and send an OrderCancelReplaceRequest (`35=G`) replacing `orig`
    /// with `cl_ord_id`, updated order parameters, and transaction time `tt`.
    ///
    /// # Errors
    ///
    /// Returns any [`std::io::Error`] from writing to the connection.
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
    /// and return `None`; application messages are returned for the caller.
    ///
    /// # Errors
    ///
    /// Returns any [`std::io::Error`] from reading a message or writing an
    /// automatic administrative reply.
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

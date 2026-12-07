//! Open API `ProtoMessage` envelope, framing and payload-type constants.
//!
//! Wire framing: each message is prefixed with a 4-byte BIG-ENDIAN length, then
//! the serialized ProtoMessage. ProtoMessage fields:
//!   1: payloadType (uint32)   2: payload (bytes)   3: clientMsgId (string, opt)
//!
//! Endpoints (TLS): demo `demo-gateway.example:5035`, live `live-gateway.example:5035`.

use crate::protobuf::{self, Value, Writer};
use std::fmt;

// ProtoOAPayloadType values.
/// Payload type of `ProtoOAApplicationAuthReq`.
pub const APPLICATION_AUTH_REQ: u32 = 2100;
/// Payload type of `ProtoOAApplicationAuthRes`.
pub const APPLICATION_AUTH_RES: u32 = 2101;
/// Payload type of `ProtoOAAccountAuthReq`.
pub const ACCOUNT_AUTH_REQ: u32 = 2102;
/// Payload type of `ProtoOAAccountAuthRes`.
pub const ACCOUNT_AUTH_RES: u32 = 2103;
/// Payload type of `ProtoOANewOrderReq`.
pub const NEW_ORDER_REQ: u32 = 2106;
/// Payload type of `ProtoOACancelOrderReq`.
pub const CANCEL_ORDER_REQ: u32 = 2108;
/// Payload type of `ProtoOAAmendOrderReq`.
pub const AMEND_ORDER_REQ: u32 = 2109;
/// Payload type of `ProtoOAAmendPositionSLTPReq`.
pub const AMEND_POSITION_SLTP_REQ: u32 = 2110;
/// Payload type of `ProtoOAClosePositionReq`.
pub const CLOSE_POSITION_REQ: u32 = 2111;
/// Payload type of `ProtoOAExecutionEvent`.
pub const EXECUTION_EVENT: u32 = 2126;
/// Payload type of `ProtoOAErrorRes`.
pub const ERROR_RES: u32 = 2142;

/// The `ProtoMessage` envelope that carries every Open API request and event.
///
/// `Debug` prints the payload length only, never its bytes, because
/// authentication requests carry client secrets and access tokens in the
/// payload.
#[derive(Clone, PartialEq)]
pub struct ProtoMessage {
    /// Payload type discriminator (field 1).
    pub payload_type: u32,
    /// The serialized inner message (field 2).
    pub payload: Vec<u8>,
    /// Optional client-chosen correlation ID (field 3).
    pub client_msg_id: Option<String>,
}

impl fmt::Debug for ProtoMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtoMessage")
            .field("payload_type", &self.payload_type)
            .field("payload_len", &self.payload.len())
            .field("client_msg_id", &self.client_msg_id)
            .finish()
    }
}

impl ProtoMessage {
    /// Create an envelope with no client message ID.
    pub fn new(payload_type: u32, payload: Vec<u8>) -> Self {
        ProtoMessage {
            payload_type,
            payload,
            client_msg_id: None,
        }
    }

    /// Attach a client message ID (field 3), which the server echoes on the response.
    pub fn with_id(mut self, id: &str) -> Self {
        self.client_msg_id = Some(id.to_string());
        self
    }

    /// Serialize the ProtoMessage (without the length prefix).
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.varint(1, self.payload_type as u64);
        w.bytes(2, &self.payload);
        if let Some(id) = &self.client_msg_id {
            w.string(3, id);
        }
        w.finish()
    }

    /// Serialize with the 4-byte big-endian length prefix (what goes on the wire).
    pub fn encode_framed(&self) -> Vec<u8> {
        let body = self.encode();
        let mut out = (body.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(&body);
        out
    }

    /// Parse a serialized envelope (without the length prefix).
    ///
    /// # Errors
    ///
    /// Returns a message when the bytes are not valid protobuf or the payload type
    /// (field 1) is missing. A missing payload decodes as empty, and a client
    /// message ID that is not UTF-8 is dropped.
    pub fn decode(data: &[u8]) -> Result<ProtoMessage, String> {
        let fields = protobuf::parse(data)?;
        let payload_type = protobuf::get_varint(&fields, 1).ok_or("missing payloadType")? as u32;
        let payload = protobuf::get_bytes(&fields, 2).unwrap_or(&[]).to_vec();
        let client_msg_id = fields
            .iter()
            .find(|(f, _)| *f == 3)
            .and_then(|(_, v)| match v {
                Value::Bytes(b) => String::from_utf8(b.clone()).ok(),
                _ => None,
            });
        Ok(ProtoMessage {
            payload_type,
            payload,
            client_msg_id,
        })
    }
}

/// Incremental deframer for the 4-byte BE length-prefixed stream.
///
/// Feed received bytes with [`Framer::push`] and drain whole messages by
/// iterating. `next` returns `None` while a frame is incomplete. A complete
/// frame whose body does not decode as a [`ProtoMessage`] is discarded and
/// `None` is returned for that call; call again for any following frame. The
/// declared length is not bounded, so callers reading from untrusted peers
/// should limit how much they feed.
///
/// `Debug` prints the buffered byte count only.
#[derive(Default)]
pub struct Framer {
    buf: Vec<u8>,
}

impl fmt::Debug for Framer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Framer")
            .field("buffered_len", &self.buf.len())
            .finish()
    }
}

impl Framer {
    /// Create an empty deframer.
    pub fn new() -> Self {
        Self::default()
    }
    /// Append received bytes. They may end part-way through a frame.
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }
}

impl Iterator for Framer {
    type Item = ProtoMessage;

    fn next(&mut self) -> Option<Self::Item> {
        if self.buf.len() < 4 {
            return None;
        }
        let len = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if self.buf.len() < 4 + len {
            return None;
        }
        let decoded = ProtoMessage::decode(&self.buf[4..4 + len]).ok();
        self.buf.drain(..4 + len);
        decoded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_roundtrip_framed() {
        let inner = {
            let mut w = Writer::new();
            w.int64(2, 123).int64(3, 456);
            w.finish()
        };
        let pm = ProtoMessage::new(NEW_ORDER_REQ, inner).with_id("c-1");
        let framed = pm.encode_framed();
        // length prefix is big-endian and correct
        let body_len = u32::from_be_bytes([framed[0], framed[1], framed[2], framed[3]]) as usize;
        assert_eq!(body_len, framed.len() - 4);

        let mut fr = Framer::new();
        fr.push(&framed[..3]); // partial
        assert!(fr.next().is_none());
        fr.push(&framed[3..]);
        let got = fr.next().unwrap();
        assert_eq!(got.payload_type, NEW_ORDER_REQ);
        assert_eq!(got.client_msg_id.as_deref(), Some("c-1"));
    }

    #[test]
    fn payload_type_values() {
        assert_eq!(NEW_ORDER_REQ, 2106);
        assert_eq!(ACCOUNT_AUTH_REQ, 2102);
        assert_eq!(EXECUTION_EVENT, 2126);
    }
}

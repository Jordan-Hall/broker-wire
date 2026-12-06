//! Open API ProtoMessage envelope + framing + payload-type constants.
//!
//! Wire framing: each message is prefixed with a 4-byte BIG-ENDIAN length, then
//! the serialized ProtoMessage. ProtoMessage fields:
//!   1: payloadType (uint32)   2: payload (bytes)   3: clientMsgId (string, opt)
//!
//! Endpoints (TLS): demo `demo-gateway.example:5035`, live `live-gateway.example:5035`.

use crate::protobuf::{self, Value, Writer};

// ProtoOAPayloadType values (from Open API protobuf schema).
pub const APPLICATION_AUTH_REQ: u32 = 2100;
pub const APPLICATION_AUTH_RES: u32 = 2101;
pub const ACCOUNT_AUTH_REQ: u32 = 2102;
pub const ACCOUNT_AUTH_RES: u32 = 2103;
pub const NEW_ORDER_REQ: u32 = 2106;
pub const CANCEL_ORDER_REQ: u32 = 2108;
pub const AMEND_ORDER_REQ: u32 = 2109;
pub const AMEND_POSITION_SLTP_REQ: u32 = 2110;
pub const CLOSE_POSITION_REQ: u32 = 2111;
pub const EXECUTION_EVENT: u32 = 2126;
pub const ERROR_RES: u32 = 2142;

#[derive(Debug, Clone, PartialEq)]
pub struct ProtoMessage {
    pub payload_type: u32,
    pub payload: Vec<u8>,
    pub client_msg_id: Option<String>,
}

impl ProtoMessage {
    pub fn new(payload_type: u32, payload: Vec<u8>) -> Self {
        ProtoMessage {
            payload_type,
            payload,
            client_msg_id: None,
        }
    }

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
#[derive(Default)]
pub struct Framer {
    buf: Vec<u8>,
}

impl Framer {
    pub fn new() -> Self {
        Self::default()
    }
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

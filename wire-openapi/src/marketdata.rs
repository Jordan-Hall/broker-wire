//! Open API real-time pricing: SubscribeSpotsReq (2127) / SpotEvent (2131).

use crate::message::ProtoMessage;
use crate::protobuf::{self, Writer};

/// Payload type of `SubscribeSpotsReq`.
pub const SUBSCRIBE_SPOTS_REQ: u32 = 2127;
/// Payload type of `UnsubscribeSpotsReq`.
pub const UNSUBSCRIBE_SPOTS_REQ: u32 = 2129;
/// Payload type of `SpotEvent`.
pub const SPOT_EVENT: u32 = 2131;

/// SubscribeSpotsReq (2127): ctidTraderAccountId(1), symbolId(repeated 2).
pub fn subscribe_spots(ctid: i64, symbol_ids: &[i64]) -> ProtoMessage {
    let mut w = Writer::new();
    w.int64(1, ctid);
    for id in symbol_ids {
        w.int64(2, *id);
    }
    ProtoMessage::new(SUBSCRIBE_SPOTS_REQ, w.finish())
}

/// UnsubscribeSpotsReq (2129): ctidTraderAccountId(1), symbolId(repeated 2).
pub fn unsubscribe_spots(ctid: i64, symbol_ids: &[i64]) -> ProtoMessage {
    let mut w = Writer::new();
    w.int64(1, ctid);
    for id in symbol_ids {
        w.int64(2, *id);
    }
    ProtoMessage::new(UNSUBSCRIBE_SPOTS_REQ, w.finish())
}

/// SpotEvent (2131): ctid(1), symbolId(2), bid(3), ask(4). Prices are integers
/// scaled by 10^5 in the Open API wire format (caller divides by the symbol's digits factor).
#[derive(Debug, Clone, PartialEq)]
pub struct SpotEvent {
    /// Symbol the quote belongs to (field 2).
    pub symbol_id: i64,
    /// Bid as a scaled integer (field 3), when the event carries it.
    pub bid: Option<i64>,
    /// Ask as a scaled integer (field 4), when the event carries it.
    pub ask: Option<i64>,
}

impl SpotEvent {
    /// Parse a `SpotEvent` envelope.
    ///
    /// Returns `None` when the payload type is not [`SPOT_EVENT`], the payload is
    /// not valid protobuf, or the symbol ID (field 2) is missing. Bid and ask are
    /// independently optional.
    pub fn parse(pm: &ProtoMessage) -> Option<SpotEvent> {
        if pm.payload_type != SPOT_EVENT {
            return None;
        }
        let f = protobuf::parse(&pm.payload).ok()?;
        Some(SpotEvent {
            symbol_id: protobuf::get_varint(&f, 2).map(|v| v as i64)?,
            bid: protobuf::get_varint(&f, 3).map(|v| v as i64),
            ask: protobuf::get_varint(&f, 4).map(|v| v as i64),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscribe_builds_with_symbols() {
        let pm = subscribe_spots(111, &[1, 2, 3]);
        assert_eq!(pm.payload_type, SUBSCRIBE_SPOTS_REQ);
        let f = protobuf::parse(&pm.payload).unwrap();
        assert_eq!(protobuf::get_varint(&f, 1), Some(111));
        // three symbolId fields present
        let n = f.iter().filter(|(t, _)| *t == 2).count();
        assert_eq!(n, 3);
    }

    #[test]
    fn spot_event_parses() {
        let mut w = Writer::new();
        w.int64(2, 22).int64(3, 7720050).int64(4, 7720110);
        let pm = ProtoMessage::new(SPOT_EVENT, w.finish());
        let se = SpotEvent::parse(&pm).unwrap();
        assert_eq!(se.symbol_id, 22);
        assert_eq!(se.bid, Some(7720050));
        assert_eq!(se.ask, Some(7720110));
    }
}

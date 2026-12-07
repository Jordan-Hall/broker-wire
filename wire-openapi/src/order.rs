//! Open API auth + order request builders, and execution-event parsing.
//!
//! Field numbers per Open API protobuf message schema.
//! All requests are wrapped by `message::ProtoMessage` with the matching
//! payloadType. Volume is in broker volume units (0.01 lot = symbol-specific; caller
//! supplies the unit value — we do not fake the lot→unit conversion, which needs
//! the symbol's lotSize from ProtoOASymbolById).

use crate::message::*;
use crate::protobuf::{self, Writer};

/// Market order type (`ProtoOAOrderType`).
pub const OT_MARKET: u64 = 1;
/// Limit order type.
pub const OT_LIMIT: u64 = 2;
/// Stop order type.
pub const OT_STOP: u64 = 3;
/// Stop-limit order type.
pub const OT_STOP_LIMIT: u64 = 6;
/// Buy side (`ProtoOATradeSide`).
pub const SIDE_BUY: u64 = 1;
/// Sell side.
pub const SIDE_SELL: u64 = 2;
/// Good-till-date time in force (`ProtoOATimeInForce`).
pub const TIF_GTD: u64 = 1;
/// Good-till-cancelled time in force.
pub const TIF_GTC: u64 = 2;
/// Immediate-or-cancel time in force.
pub const TIF_IOC: u64 = 3;
/// Fill-or-kill time in force.
pub const TIF_FOK: u64 = 4;

/// ApplicationAuthReq (2100): clientId(1), clientSecret(2).
pub fn application_auth(client_id: &str, client_secret: &str) -> ProtoMessage {
    let mut w = Writer::new();
    w.string(1, client_id).string(2, client_secret);
    ProtoMessage::new(APPLICATION_AUTH_REQ, w.finish())
}

/// AccountAuthReq (2102): ctidTraderAccountId(1), accessToken(2).
pub fn account_auth(ctid_trader_account_id: i64, access_token: &str) -> ProtoMessage {
    let mut w = Writer::new();
    w.int64(1, ctid_trader_account_id).string(2, access_token);
    ProtoMessage::new(ACCOUNT_AUTH_REQ, w.finish())
}

/// Parameters of a `NewOrderReq`.
///
/// Use the `OT_*`, `SIDE_*` and `TIF_*` constants for the numeric fields.
#[derive(Debug, Clone)]
pub struct NewOrder {
    /// Trading account the order is for. [`crate::OpenApiClient::new_order`]
    /// overwrites this with the client's own account ID.
    pub ctid_trader_account_id: i64,
    /// Broker symbol ID.
    pub symbol_id: i64,
    /// Order type: one of the `OT_*` constants.
    pub order_type: u64,
    /// Trade side: [`SIDE_BUY`] or [`SIDE_SELL`].
    pub side: u64,
    /// Volume in broker volume units (not lots).
    pub volume: i64,
    /// Limit price, written only when set.
    pub limit_price: Option<f64>,
    /// Stop price, written only when set.
    pub stop_price: Option<f64>,
    /// Time in force: one of the `TIF_*` constants.
    pub tif: u64,
    /// Caller's own label. It is not written into the encoded request.
    pub label: Option<String>,
}

impl NewOrder {
    /// NewOrderReq (2106): ctid(2), symbolId(3), orderType(4), tradeSide(5),
    /// volume(6), limitPrice(7), stopPrice(8), timeInForce(9).
    pub fn encode(&self) -> ProtoMessage {
        let mut w = Writer::new();
        w.int64(2, self.ctid_trader_account_id)
            .int64(3, self.symbol_id)
            .varint(4, self.order_type)
            .varint(5, self.side)
            .int64(6, self.volume)
            .varint(9, self.tif);
        if let Some(p) = self.limit_price {
            w.double(7, p);
        }
        if let Some(s) = self.stop_price {
            w.double(8, s);
        }
        ProtoMessage::new(NEW_ORDER_REQ, w.finish())
    }
}

/// CancelOrderReq (2108): ctid(1), orderId(2).
pub fn cancel_order(ctid: i64, order_id: i64) -> ProtoMessage {
    let mut w = Writer::new();
    w.int64(1, ctid).int64(2, order_id);
    ProtoMessage::new(CANCEL_ORDER_REQ, w.finish())
}

/// AmendOrderReq (2109): ctid(1), orderId(2), volume(3), limitPrice(4), stopPrice(5).
pub fn amend_order(
    ctid: i64,
    order_id: i64,
    volume: Option<i64>,
    limit_price: Option<f64>,
    stop_price: Option<f64>,
) -> ProtoMessage {
    let mut w = Writer::new();
    w.int64(1, ctid).int64(2, order_id);
    if let Some(v) = volume {
        w.int64(3, v);
    }
    if let Some(p) = limit_price {
        w.double(4, p);
    }
    if let Some(s) = stop_price {
        w.double(5, s);
    }
    ProtoMessage::new(AMEND_ORDER_REQ, w.finish())
}

/// AmendPositionSLTPReq (2110): ctid(1), positionId(2), stopLoss(3), takeProfit(4).
pub fn amend_position_sltp(
    ctid: i64,
    position_id: i64,
    stop_loss: Option<f64>,
    take_profit: Option<f64>,
) -> ProtoMessage {
    let mut w = Writer::new();
    w.int64(1, ctid).int64(2, position_id);
    if let Some(sl) = stop_loss {
        w.double(3, sl);
    }
    if let Some(tp) = take_profit {
        w.double(4, tp);
    }
    ProtoMessage::new(AMEND_POSITION_SLTP_REQ, w.finish())
}

/// ClosePositionReq (2111): ctid(1), positionId(2), volume(3). Partial close = a
/// volume smaller than the position's; full close = the whole volume.
pub fn close_position(ctid: i64, position_id: i64, volume: i64) -> ProtoMessage {
    let mut w = Writer::new();
    w.int64(1, ctid).int64(2, position_id).int64(3, volume);
    ProtoMessage::new(CLOSE_POSITION_REQ, w.finish())
}

/// Minimal parse of an ExecutionEvent (2126): executionType(2) and errorCode(...)
/// are the fields we branch on; full order/position detail lives in embedded
/// sub-messages that callers can parse from the payload as needed.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutionEvent {
    /// `ProtoOAExecutionType` (field 2), when present.
    pub execution_type: Option<u64>,
}

impl ExecutionEvent {
    /// Parse an `ExecutionEvent` envelope.
    ///
    /// Returns `None` when the payload type is not [`EXECUTION_EVENT`] or the
    /// payload is not valid protobuf.
    pub fn parse(pm: &ProtoMessage) -> Option<ExecutionEvent> {
        if pm.payload_type != EXECUTION_EVENT {
            return None;
        }
        let fields = protobuf::parse(&pm.payload).ok()?;
        Some(ExecutionEvent {
            execution_type: protobuf::get_varint(&fields, 2),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_limit_order_encodes_expected_fields() {
        let o = NewOrder {
            ctid_trader_account_id: 111,
            symbol_id: 22,
            order_type: OT_LIMIT,
            side: SIDE_BUY,
            volume: 100000,
            limit_price: Some(75000.0),
            stop_price: None,
            tif: TIF_GTC,
            label: None,
        };
        let pm = o.encode();
        assert_eq!(pm.payload_type, NEW_ORDER_REQ);
        let f = protobuf::parse(&pm.payload).unwrap();
        assert_eq!(protobuf::get_varint(&f, 2), Some(111)); // ctid
        assert_eq!(protobuf::get_varint(&f, 3), Some(22)); // symbolId
        assert_eq!(protobuf::get_varint(&f, 4), Some(OT_LIMIT));
        assert_eq!(protobuf::get_varint(&f, 5), Some(SIDE_BUY));
        assert_eq!(protobuf::get_varint(&f, 6), Some(100000));
        assert_eq!(protobuf::get_double(&f, 7), Some(75000.0));
        assert_eq!(protobuf::get_varint(&f, 9), Some(TIF_GTC));
        assert!(protobuf::get_double(&f, 8).is_none()); // no stop on a plain limit
    }

    #[test]
    fn stop_order_has_stop_not_limit() {
        let o = NewOrder {
            ctid_trader_account_id: 1,
            symbol_id: 2,
            order_type: OT_STOP,
            side: SIDE_SELL,
            volume: 1000,
            limit_price: None,
            stop_price: Some(70000.0),
            tif: TIF_GTC,
            label: None,
        };
        let f = protobuf::parse(&o.encode().payload).unwrap();
        assert_eq!(protobuf::get_varint(&f, 4), Some(OT_STOP));
        assert_eq!(protobuf::get_double(&f, 8), Some(70000.0));
        assert!(protobuf::get_double(&f, 7).is_none());
    }

    #[test]
    fn close_and_cancel_and_auth_build() {
        assert_eq!(
            application_auth("id", "sec").payload_type,
            APPLICATION_AUTH_REQ
        );
        assert_eq!(account_auth(5, "tok").payload_type, ACCOUNT_AUTH_REQ);
        assert_eq!(cancel_order(1, 2).payload_type, CANCEL_ORDER_REQ);
        let cp = close_position(1, 99, 500);
        assert_eq!(cp.payload_type, CLOSE_POSITION_REQ);
        let f = protobuf::parse(&cp.payload).unwrap();
        assert_eq!(protobuf::get_varint(&f, 3), Some(500)); // partial volume
    }
}

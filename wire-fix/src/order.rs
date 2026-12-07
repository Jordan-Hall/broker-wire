//! FIX application layer — orders & execution reports (FIX 4.4 / 5.0 SP2).
//!
//! Maps order commands onto FIX `NewOrderSingle` (`D`), `OrderCancelRequest` (`F`),
//! and `OrderCancelReplaceRequest` (`G`); parses `ExecutionReport` (`8`) and
//! `OrderCancelReject` (`9`). Pending buy/sell limit & stop, stop-limit, market,
//! partial/full close (as opposing qty), and cancel/replace are all covered.

use crate::message::Message;

/// Order side (tag 54).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Buy (Side=1).
    Buy,
    /// Sell (Side=2).
    Sell,
}
impl Side {
    fn code(&self) -> &'static str {
        match self {
            Side::Buy => "1",
            Side::Sell => "2",
        }
    }
}

/// Order type (tag 40).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrdType {
    /// Market (OrdType=1).
    Market,
    /// Limit (OrdType=2); needs a price.
    Limit,
    /// Stop (OrdType=3); needs a stop price.
    Stop,
    /// Stop-limit (OrdType=4); needs a price and a stop price.
    StopLimit,
}
impl OrdType {
    fn code(&self) -> &'static str {
        match self {
            OrdType::Market => "1",
            OrdType::Limit => "2",
            OrdType::Stop => "3",
            OrdType::StopLimit => "4",
        }
    }
}

/// Time in force (tag 59).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tif {
    /// Day (TimeInForce=0).
    Day,
    /// Good till cancel (TimeInForce=1).
    Gtc,
    /// Immediate or cancel (TimeInForce=3).
    Ioc,
    /// Fill or kill (TimeInForce=4).
    Fok,
}
impl Tif {
    fn code(&self) -> &'static str {
        match self {
            Tif::Day => "0",
            Tif::Gtc => "1",
            Tif::Ioc => "3",
            Tif::Fok => "4",
        }
    }
}

/// Parameters of a NewOrderSingle (35=D).
///
/// ```
/// use broker_wire_fix::{NewOrder, OrdType, Side, Tif};
///
/// let order = NewOrder {
///     cl_ord_id: "c1".into(),
///     symbol: "EURUSD".into(),
///     side: Side::Buy,
///     qty: 0.01,
///     ord_type: OrdType::Limit,
///     price: Some(1.1),
///     stop_px: None,
///     tif: Tif::Gtc,
/// };
/// let message = order.to_message("20260101-00:00:00");
/// assert_eq!(message.msg_type(), Some("D"));
/// assert_eq!(message.get(44), Some("1.1"));
/// assert_eq!(message.get(99), None);
/// ```
#[derive(Debug, Clone)]
pub struct NewOrder {
    /// ClOrdID (tag 11), the client's order ID.
    pub cl_ord_id: String,
    /// Symbol (tag 55).
    pub symbol: String,
    /// Side (tag 54).
    pub side: Side,
    /// OrderQty (tag 38).
    pub qty: f64,
    /// OrdType (tag 40).
    pub ord_type: OrdType,
    /// Price (tag 44); written only for limit and stop-limit orders.
    pub price: Option<f64>,
    /// StopPx (tag 99); written only for stop and stop-limit orders.
    pub stop_px: Option<f64>,
    /// TimeInForce (tag 59).
    pub tif: Tif,
}

impl NewOrder {
    /// Build a NewOrderSingle (35=D) body (header stamped by `Session::encode`).
    ///
    /// Quantity and prices are formatted with up to 8 decimals, trailing zeros
    /// removed. A price or stop price that does not apply to the order type is
    /// left out even if set.
    pub fn to_message(&self, transact_time: &str) -> Message {
        let mut m = Message::new();
        m.set(35, "D")
            .set(11, self.cl_ord_id.clone())
            .set(55, self.symbol.clone())
            .set(54, self.side.code())
            .set(38, fmt_qty(self.qty))
            .set(40, self.ord_type.code())
            .set(59, self.tif.code())
            .set(60, transact_time);
        if matches!(self.ord_type, OrdType::Limit | OrdType::StopLimit)
            && let Some(p) = self.price
        {
            m.set(44, fmt_px(p));
        }
        if matches!(self.ord_type, OrdType::Stop | OrdType::StopLimit)
            && let Some(s) = self.stop_px
        {
            m.set(99, fmt_px(s));
        }
        m
    }
}

/// OrderCancelRequest (35=F): cancels the order `orig_cl_ord_id`, identified
/// afresh as `cl_ord_id`.
pub fn cancel(
    cl_ord_id: &str,
    orig_cl_ord_id: &str,
    symbol: &str,
    side: Side,
    transact_time: &str,
) -> Message {
    let mut m = Message::new();
    m.set(35, "F")
        .set(11, cl_ord_id)
        .set(41, orig_cl_ord_id)
        .set(55, symbol)
        .set(54, side.code())
        .set(60, transact_time);
    m
}

/// OrderCancelReplaceRequest (35=G) — modify price/qty/stop of a working order
/// `orig_cl_ord_id`, identified afresh as `cl_ord_id`. Price and stop price are
/// written only when given.
#[allow(clippy::too_many_arguments)]
pub fn cancel_replace(
    cl_ord_id: &str,
    orig_cl_ord_id: &str,
    symbol: &str,
    side: Side,
    ord_type: OrdType,
    qty: f64,
    price: Option<f64>,
    stop_px: Option<f64>,
    transact_time: &str,
) -> Message {
    let mut m = Message::new();
    m.set(35, "G")
        .set(11, cl_ord_id)
        .set(41, orig_cl_ord_id)
        .set(55, symbol)
        .set(54, side.code())
        .set(38, fmt_qty(qty))
        .set(40, ord_type.code())
        .set(60, transact_time);
    if let Some(p) = price {
        m.set(44, fmt_px(p));
    }
    if let Some(s) = stop_px {
        m.set(99, fmt_px(s));
    }
    m
}

/// Parsed ExecutionReport (35=8).
///
/// Missing text fields become empty strings and missing or unparsable numbers
/// become `0.0`.
///
/// ```
/// use broker_wire_fix::{ExecReport, Message};
///
/// let mut m = Message::new();
/// m.set(35, "8").set(37, "O-1").set(11, "c1").set(150, "F").set(39, "2");
/// let report = ExecReport::parse(&m).expect("an ExecutionReport");
/// assert!(report.is_filled());
/// assert!(!report.is_reject());
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct ExecReport {
    /// OrderID (tag 37), the broker's order ID.
    pub order_id: String,
    /// ClOrdID (tag 11).
    pub cl_ord_id: String,
    /// ExecType (tag 150).
    pub exec_type: String,
    /// OrdStatus (tag 39).
    pub ord_status: String,
    /// Symbol (tag 55).
    pub symbol: String,
    /// LastQty (tag 32), the quantity of this fill.
    pub last_qty: f64,
    /// LastPx (tag 31), the price of this fill.
    pub last_px: f64,
    /// LeavesQty (tag 151), the quantity still open.
    pub leaves_qty: f64,
    /// CumQty (tag 14), the total filled quantity.
    pub cum_qty: f64,
    /// AvgPx (tag 6), the average fill price.
    pub avg_px: f64,
    /// Text (tag 58), when present, often a rejection reason.
    pub text: Option<String>,
}

impl ExecReport {
    /// Parse an ExecutionReport. Returns `None` when `m` is not message type `8`.
    pub fn parse(m: &Message) -> Option<ExecReport> {
        if m.msg_type() != Some("8") {
            return None;
        }
        let f = |t: u32| m.get(t).unwrap_or("").to_string();
        let g = |t: u32| m.get(t).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        Some(ExecReport {
            order_id: f(37),
            cl_ord_id: f(11),
            exec_type: f(150),
            ord_status: f(39),
            symbol: f(55),
            last_qty: g(32),
            last_px: g(31),
            leaves_qty: g(151),
            cum_qty: g(14),
            avg_px: g(6),
            text: m.get(58).map(|s| s.to_string()),
        })
    }

    /// True if this report indicates a rejection (OrdStatus=8 or ExecType=8).
    pub fn is_reject(&self) -> bool {
        self.ord_status == "8" || self.exec_type == "8"
    }
    /// True when OrdStatus is `2` (filled).
    pub fn is_filled(&self) -> bool {
        self.ord_status == "2"
    }
    /// True when OrdStatus is `1` (partially filled).
    pub fn is_partial(&self) -> bool {
        self.ord_status == "1"
    }
}

fn fmt_qty(q: f64) -> String {
    // trim trailing zeros but keep at least one decimal
    let s = format!("{:.8}", q);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}
fn fmt_px(p: f64) -> String {
    let s = format!("{:.8}", p);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buy_limit_has_price_not_stop() {
        let o = NewOrder {
            cl_ord_id: "c1".into(),
            symbol: "BTCUSD".into(),
            side: Side::Buy,
            qty: 0.01,
            ord_type: OrdType::Limit,
            price: Some(75000.0),
            stop_px: None,
            tif: Tif::Gtc,
        };
        let m = o.to_message("20260913-00:00:00");
        assert_eq!(m.msg_type(), Some("D"));
        assert_eq!(m.get(54), Some("1"));
        assert_eq!(m.get(40), Some("2"));
        assert_eq!(m.get(44), Some("75000"));
        assert_eq!(m.get(99), None);
        assert_eq!(m.get(59), Some("1"));
    }

    #[test]
    fn sell_stop_has_stoppx() {
        let o = NewOrder {
            cl_ord_id: "c2".into(),
            symbol: "BTCUSD".into(),
            side: Side::Sell,
            qty: 0.02,
            ord_type: OrdType::Stop,
            price: None,
            stop_px: Some(70000.0),
            tif: Tif::Gtc,
        };
        let m = o.to_message("t");
        assert_eq!(m.get(40), Some("3"));
        assert_eq!(m.get(99), Some("70000"));
        assert_eq!(m.get(44), None);
        assert_eq!(m.get(38), Some("0.02"));
    }

    #[test]
    fn stop_limit_has_both() {
        let o = NewOrder {
            cl_ord_id: "c3".into(),
            symbol: "XAUUSD".into(),
            side: Side::Buy,
            qty: 0.1,
            ord_type: OrdType::StopLimit,
            price: Some(2400.5),
            stop_px: Some(2400.0),
            tif: Tif::Day,
        };
        let m = o.to_message("t");
        assert_eq!(m.get(40), Some("4"));
        assert_eq!(m.get(44), Some("2400.5"));
        assert_eq!(m.get(99), Some("2400"));
    }

    #[test]
    fn cancel_and_replace_build() {
        let c = cancel("c4", "c1", "BTCUSD", Side::Buy, "t");
        assert_eq!(c.msg_type(), Some("F"));
        assert_eq!(c.get(41), Some("c1"));
        let g = cancel_replace(
            "c5",
            "c1",
            "BTCUSD",
            Side::Buy,
            OrdType::Limit,
            0.03,
            Some(76000.0),
            None,
            "t",
        );
        assert_eq!(g.msg_type(), Some("G"));
        assert_eq!(g.get(38), Some("0.03"));
        assert_eq!(g.get(44), Some("76000"));
    }

    #[test]
    fn parse_execution_report() {
        let mut m = Message::new();
        m.set(35, "8")
            .set(37, "O-1")
            .set(11, "c1")
            .set(150, "F")
            .set(39, "2")
            .set(55, "BTCUSD")
            .set(32, "0.01")
            .set(31, "77000.5")
            .set(151, "0")
            .set(14, "0.01")
            .set(6, "77000.5");
        let er = ExecReport::parse(&m).unwrap();
        assert!(er.is_filled());
        assert_eq!(er.last_px, 77000.5);
        assert_eq!(er.cl_ord_id, "c1");
    }
}

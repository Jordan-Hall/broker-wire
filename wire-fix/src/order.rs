//! FIX application layer — orders & execution reports (FIX 4.4 / 5.0 SP2).
//!
//! Maps order commands onto FIX `NewOrderSingle` (`D`), `OrderCancelRequest` (`F`),
//! and `OrderCancelReplaceRequest` (`G`); parses `ExecutionReport` (`8`) and
//! `OrderCancelReject` (`9`). Pending buy/sell limit & stop, stop-limit, market,
//! partial/full close (as opposing qty), and cancel/replace are all covered.

use crate::message::Message;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Buy,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrdType {
    Market,    // 1
    Limit,     // 2  -> needs price
    Stop,      // 3  -> needs stop_px
    StopLimit, // 4  -> needs price + stop_px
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tif {
    Day, // 0
    Gtc, // 1
    Ioc, // 3
    Fok, // 4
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

#[derive(Debug, Clone)]
pub struct NewOrder {
    pub cl_ord_id: String,
    pub symbol: String,
    pub side: Side,
    pub qty: f64,
    pub ord_type: OrdType,
    pub price: Option<f64>,   // tag 44 (limit / stop-limit)
    pub stop_px: Option<f64>, // tag 99 (stop / stop-limit)
    pub tif: Tif,
}

impl NewOrder {
    /// Build a NewOrderSingle (35=D) body (header stamped by Session::encode).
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

/// OrderCancelRequest (35=F).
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

/// OrderCancelReplaceRequest (35=G) — modify price/qty/stop of a working order.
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
#[derive(Debug, Clone, PartialEq)]
pub struct ExecReport {
    pub order_id: String,     // 37
    pub cl_ord_id: String,    // 11
    pub exec_type: String,    // 150
    pub ord_status: String,   // 39
    pub symbol: String,       // 55
    pub last_qty: f64,        // 32
    pub last_px: f64,         // 31
    pub leaves_qty: f64,      // 151
    pub cum_qty: f64,         // 14
    pub avg_px: f64,          // 6
    pub text: Option<String>, // 58
}

impl ExecReport {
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
    pub fn is_filled(&self) -> bool {
        self.ord_status == "2"
    }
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

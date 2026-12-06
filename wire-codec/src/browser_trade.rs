//! Trade request records for a browser-owned session.
//!
//! Accepts a standard JSON trade command (`{"type":"market",...}`) and builds
//! the 800-byte wire request record. A refusal here happens before anything is
//! written to the socket: it is a definite "not sent".
use crate::{
    records::{Deal, Order, Symbol},
    trade::{MarketTradeFields, build_trade_record},
};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TradeCommand {
    Market {
        symbol: String,
        side: Side,
        volume: f64,
        #[serde(default)]
        sl: f64,
        #[serde(default)]
        tp: f64,
        #[serde(default)]
        comment: String,
    },
    Pending {
        symbol: String,
        kind: PendingKind,
        volume: f64,
        price: f64,
        #[serde(default)]
        sl: f64,
        #[serde(default)]
        tp: f64,
        #[serde(default)]
        stop_limit: f64,
        #[serde(default)]
        expiry: i64,
        #[serde(default)]
        comment: String,
    },
    ModifyPosition {
        ticket: u64,
        sl: f64,
        tp: f64,
    },
    ModifyOrder {
        ticket: u64,
        price: f64,
        sl: f64,
        tp: f64,
    },
    ClosePosition {
        ticket: u64,
        #[serde(default)]
        volume: Option<f64>,
    },
    CancelOrder {
        ticket: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Buy,
    Sell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingKind {
    BuyLimit,
    SellLimit,
    BuyStop,
    SellStop,
    BuyStopLimit,
    SellStopLimit,
}

impl PendingKind {
    fn code(self) -> i32 {
        match self {
            PendingKind::BuyLimit => 2,
            PendingKind::SellLimit => 3,
            PendingKind::BuyStop => 4,
            PendingKind::SellStop => 5,
            PendingKind::BuyStopLimit => 6,
            PendingKind::SellStopLimit => 7,
        }
    }
}

impl TradeCommand {
    /// The symbol an entry names; None for a change to a ticket.
    pub fn symbol(&self) -> Option<&str> {
        match self {
            TradeCommand::Market { symbol, .. } | TradeCommand::Pending { symbol, .. } => {
                Some(symbol)
            }
            _ => None,
        }
    }
    pub fn position_ticket(&self) -> Option<u64> {
        match self {
            TradeCommand::ModifyPosition { ticket, .. }
            | TradeCommand::ClosePosition { ticket, .. } => Some(*ticket),
            _ => None,
        }
    }
    pub fn order_ticket(&self) -> Option<u64> {
        match self {
            TradeCommand::ModifyOrder { ticket, .. } | TradeCommand::CancelOrder { ticket } => {
                Some(*ticket)
            }
            _ => None,
        }
    }
}

/// A request refused before sending, with its protocol return code.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub retcode: i32,
    pub message: String,
}

fn refuse(retcode: i32, message: &str) -> Refusal {
    Refusal {
        retcode,
        message: message.into(),
    }
}

/// What the session knows that the record needs.
pub struct Context<'a> {
    pub login: u64,
    pub request_id: i32,
    /// Looks up a symbol of the current book by name.
    pub symbol: &'a dyn Fn(&str) -> Option<Symbol>,
    pub position: Option<Deal>,
    pub order: Option<Order>,
    /// The current bid and ask, needed for instant-execution market prices.
    pub quote: Option<(f64, f64)>,
    /// Broker server clock minus UTC, for a pending order's expiry.
    pub server_offset_seconds: Option<i64>,
}

fn volume(v: f64, s: &Symbol) -> Result<u64, Refusal> {
    let scaled = v * 1e8;
    if !v.is_finite() || scaled < 0.0 || scaled > u64::MAX as f64 {
        return Err(refuse(10014, "invalid volume"));
    }
    let units = scaled.round() as u64;
    if units < s.volume_min
        || units > s.volume_max
        || s.volume_step == 0
        || !units.is_multiple_of(s.volume_step)
    {
        return Err(refuse(10014, "volume violates native symbol limits"));
    }
    Ok(units)
}

/// The 800-byte trade record for one command.
pub fn trade_record(command: &TradeCommand, cx: &Context<'_>) -> Result<Vec<u8>, Refusal> {
    if cx.request_id <= 0 {
        return Err(refuse(10013, "trade request ID must be positive"));
    }
    let symbol = |name: &str| (cx.symbol)(name).ok_or_else(|| refuse(10013, "unknown symbol"));
    let position = || {
        cx.position
            .clone()
            .ok_or_else(|| refuse(10036, "position not found"))
    };
    let order = || {
        cx.order
            .clone()
            .ok_or_else(|| refuse(10035, "order not found"))
    };
    let mut f = MarketTradeFields {
        request_id: cx.request_id,
        login: cx.login,
        ..Default::default()
    };
    match command {
        TradeCommand::Market {
            symbol: name,
            side,
            volume: v,
            sl,
            tp,
            comment,
        } => {
            let s = symbol(name)?;
            f.symbol = name.clone();
            f.trade_type = s.execution_mode + 1;
            f.order_type = i32::from(*side == Side::Sell);
            f.volume_units = volume(*v, &s)?;
            f.stop_loss = *sl;
            f.take_profit = *tp;
            f.comment = comment.clone();
        }
        TradeCommand::Pending {
            symbol: name,
            kind,
            volume: v,
            price,
            sl,
            tp,
            stop_limit,
            expiry,
            comment,
        } => {
            let s = symbol(name)?;
            f.symbol = name.clone();
            f.trade_type = 5;
            f.order_type = kind.code();
            f.volume_units = volume(*v, &s)?;
            f.price = *price;
            f.stop_loss = *sl;
            f.take_profit = *tp;
            f.stop_limit_price = *stop_limit;
            f.comment = comment.clone();
            if *expiry > 0 {
                let offset = cx
                    .server_offset_seconds
                    .ok_or_else(|| refuse(10022, "the server timezone is unknown"))?;
                f.expiration_type = 2;
                f.expiration_time = expiry
                    .checked_add(offset)
                    .ok_or_else(|| refuse(10022, "invalid expiry"))?;
            }
        }
        TradeCommand::ModifyPosition { ticket, sl, tp } => {
            let p = position()?;
            f.symbol = p.symbol.clone();
            f.trade_type = 6;
            f.position_ticket =
                i64::try_from(*ticket).map_err(|_| refuse(10013, "ticket out of range"))?;
            f.order_type = p.kind;
            f.stop_loss = *sl;
            f.take_profit = *tp;
        }
        TradeCommand::ModifyOrder {
            ticket,
            price,
            sl,
            tp,
        } => {
            let o = order()?;
            f.symbol = o.symbol.clone();
            f.trade_type = 7;
            f.order_ticket =
                i64::try_from(*ticket).map_err(|_| refuse(10013, "ticket out of range"))?;
            f.order_type = o.kind;
            f.price = *price;
            f.stop_loss = *sl;
            f.take_profit = *tp;
            f.stop_limit_price = o.stop_limit;
            f.expiration_time = o.expiration;
            if o.expiration > 0 {
                f.expiration_type = 2;
            }
        }
        TradeCommand::ClosePosition { ticket, volume: v } => {
            let p = position()?;
            let s = symbol(&p.symbol)?;
            f.symbol = p.symbol.clone();
            f.trade_type = s.execution_mode + 1;
            f.position_ticket =
                i64::try_from(*ticket).map_err(|_| refuse(10013, "ticket out of range"))?;
            f.order_type = 1 - p.kind;
            f.volume_units = volume(v.unwrap_or(p.volume as f64 / 1e8), &s)?;
            if f.volume_units > p.volume {
                return Err(refuse(10038, "close volume exceeds position"));
            }
        }
        TradeCommand::CancelOrder { ticket } => {
            let o = order()?;
            f.symbol = o.symbol.clone();
            f.trade_type = 8;
            f.order_ticket =
                i64::try_from(*ticket).map_err(|_| refuse(10013, "ticket out of range"))?;
            f.order_type = o.kind;
        }
    }
    let s = symbol(&f.symbol)?;
    f.digits = s.digits;
    f.fill_policy = if f.trade_type == 5 {
        2
    } else if s.execution_mode >= 2 && s.filling_flags & 2 != 0 {
        1
    } else {
        0
    };
    if matches!(f.trade_type, 1..=4) && s.execution_mode < 2 {
        let (bid, ask) = cx
            .quote
            .ok_or_else(|| refuse(10021, "native execution requires a current quote"))?;
        f.price = if f.order_type == 0 { ask } else { bid };
        f.deviation = 20;
    }
    for p in [f.price, f.stop_loss, f.take_profit, f.stop_limit_price] {
        if !p.is_finite() || p < 0.0 {
            return Err(refuse(10015, "invalid price"));
        }
    }
    if f.comment.encode_utf16().count() > 31 {
        return Err(refuse(10013, "trade comment exceeds 31 UTF-16 units"));
    }
    build_trade_record(&f).map_err(|error| refuse(10013, &error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trade::{Value, parse_trade_record};

    fn gold() -> Symbol {
        let mut s = Symbol::parse(&[0; 1952], &[0; 1228]).unwrap();
        s.name = "XAUUSD".into();
        s.digits = 2;
        s.execution_mode = 2;
        s.volume_min = 1_000_000;
        s.volume_max = 10_000_000_000;
        s.volume_step = 1_000_000;
        s
    }
    fn cx(lookup: &dyn Fn(&str) -> Option<Symbol>) -> Context<'_> {
        Context {
            login: 26162956,
            request_id: 7,
            symbol: lookup,
            position: None,
            order: None,
            quote: None,
            server_offset_seconds: Some(7200),
        }
    }

    #[test]
    fn a_pending_entry_encodes_expected_wire_record() {
        let lookup = |name: &str| (name == "XAUUSD").then(gold);
        let command: TradeCommand = serde_json::from_str(r#"{"type":"pending","symbol":"XAUUSD","kind":"buy_limit","volume":0.01,"price":2000.5,"sl":1990,"tp":2020,"comment":"web#1a2b3c4d"}"#).unwrap();
        let record = parse_trade_record(&trade_record(&command, &cx(&lookup)).unwrap()).unwrap();
        assert_eq!(record.get("request_id"), Some(&Value::I32(7)));
        assert_eq!(record.get("login"), Some(&Value::U64(26162956)));
        assert_eq!(record.get("trade_type"), Some(&Value::I32(5)));
        assert_eq!(record.get("order_type"), Some(&Value::I32(2)));
        assert_eq!(record.get("volume_units"), Some(&Value::U64(1_000_000)));
        assert_eq!(record.get("fill_policy"), Some(&Value::I32(2)));
    }

    #[test]
    fn refusals_happen_before_anything_is_sent() {
        let lookup = |name: &str| (name == "XAUUSD").then(gold);
        let odd: TradeCommand = serde_json::from_str(
            r#"{"type":"market","symbol":"XAUUSD","side":"buy","volume":0.015}"#,
        )
        .unwrap();
        assert_eq!(trade_record(&odd, &cx(&lookup)).unwrap_err().retcode, 10014);
        let close: TradeCommand =
            serde_json::from_str(r#"{"type":"close_position","ticket":5}"#).unwrap();
        assert_eq!(
            trade_record(&close, &cx(&lookup)).unwrap_err().retcode,
            10036
        );
        let unknown: TradeCommand = serde_json::from_str(
            r#"{"type":"market","symbol":"EURUSD","side":"sell","volume":0.01}"#,
        )
        .unwrap();
        assert_eq!(
            trade_record(&unknown, &cx(&lookup)).unwrap_err().retcode,
            10013
        );
        let mut zero = cx(&lookup);
        zero.request_id = 0;
        let market: TradeCommand = serde_json::from_str(
            r#"{"type":"market","symbol":"XAUUSD","side":"buy","volume":0.01}"#,
        )
        .unwrap();
        assert_eq!(trade_record(&market, &zero).unwrap_err().retcode, 10013);
    }
}

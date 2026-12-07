//! FIX market-data (real-time pricing): MarketDataRequest (35=V) and parsing of
//! MarketDataSnapshotFullRefresh (35=W) / MarketDataIncrementalRefresh (35=X).

use crate::message::Message;

/// Build a MarketDataRequest subscribing to Bid+Offer for `symbols`.
/// 263 SubscriptionRequestType: 1 = Snapshot+Updates. 264 MarketDepth: 1 = top of book.
pub fn market_data_request(md_req_id: &str, symbols: &[&str]) -> Message {
    let mut m = Message::new();
    m.set(35, "V")
        .set(262, md_req_id)
        .set(263, "1")
        .set(264, "1")
        .set(265, "1"); // MDUpdateType: 1 = Incremental
    // NoMDEntryTypes = 2 (Bid=0, Offer=1)
    m.set(267, "2").set(269, "0").set(269, "1");
    // NoRelatedSym group
    m.set(146, symbols.len().to_string());
    for s in symbols {
        m.set(55, *s);
    }
    m
}

/// Extract (symbol, bid, ask) from a snapshot/incremental if present. This is a
/// simplified reader: it pairs MDEntryType(269) with MDEntryPx(270) in order.
///
/// Returns `None` unless the message type is `W` or `X`. The symbol is empty
/// when tag 55 is absent, and a side is `None` when no entry of that type
/// (`0` bid, `1` offer) carried a parsable price; the last entry wins.
pub fn read_bid_ask(m: &Message) -> Option<(String, Option<f64>, Option<f64>)> {
    if !matches!(m.msg_type(), Some("W") | Some("X")) {
        return None;
    }
    let symbol = m.get(55).unwrap_or("").to_string();
    let mut bid = None;
    let mut ask = None;
    let mut pending: Option<&str> = None;
    for (tag, val) in &m.fields {
        match *tag {
            269 => pending = Some(val),
            270 => {
                if let (Some(t), Ok(px)) = (pending, val.parse::<f64>()) {
                    if t == "0" {
                        bid = Some(px);
                    } else if t == "1" {
                        ask = Some(px);
                    }
                }
            }
            _ => {}
        }
    }
    Some((symbol, bid, ask))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md_request_has_symbols_and_entry_types() {
        let m = market_data_request("R-1", &["BTCUSD", "XAUUSD"]);
        assert_eq!(m.msg_type(), Some("V"));
        assert_eq!(m.get(263), Some("1"));
        assert_eq!(m.get(267), Some("2"));
        assert_eq!(m.get(146), Some("2"));
        // both symbols present
        let syms: Vec<_> = m
            .fields
            .iter()
            .filter(|(t, _)| *t == 55)
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(syms, vec!["BTCUSD", "XAUUSD"]);
    }

    #[test]
    fn parse_snapshot_bid_ask() {
        let mut m = Message::new();
        m.set(35, "W")
            .set(55, "BTCUSD")
            .set(269, "0")
            .set(270, "77200.5")
            .set(269, "1")
            .set(270, "77201.0");
        let (sym, bid, ask) = read_bid_ask(&m).unwrap();
        assert_eq!(sym, "BTCUSD");
        assert_eq!(bid, Some(77200.5));
        assert_eq!(ask, Some(77201.0));
    }
}

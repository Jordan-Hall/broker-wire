//! Catalog-scaled quote observations. No clock normalization or execution authority.
use crate::{
    error::{ProtocolError, Result},
    records::Symbol,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const MAX_RECORDS: usize = 5000;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
fn error(value: &str) -> ProtocolError {
    ProtocolError::new(value)
}
#[derive(Clone, PartialEq)]
struct Catalog {
    name: String,
    digits: i32,
}
#[derive(Clone, Copy)]
struct Side {
    raw: i64,
    seconds: i64,
    component: Option<i64>,
}
struct Observation {
    catalog: Catalog,
    bid: Option<Side>,
    ask: Option<Side>,
    seconds: i64,
    component: Option<i64>,
    command: u8,
}
struct State {
    catalog: BTreeMap<i32, Catalog>,
    observations: BTreeMap<i32, Observation>,
}

#[derive(Serialize)]
struct SideView {
    raw_integer: String,
    server_seconds: String,
    raw_millisecond_component: Option<String>,
}
impl Side {
    fn view(self) -> SideView {
        SideView {
            raw_integer: self.raw.to_string(),
            server_seconds: self.seconds.to_string(),
            raw_millisecond_component: self.component.map(|value| value.to_string()),
        }
    }
}
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum Price {
    AwaitingBothSides,
    PrecisionUnavailable,
    Nonpositive { bid: f64, ask: f64 },
    Crossed { bid: f64, ask: f64 },
    Quoted { bid: f64, ask: f64 },
}
fn price(value: &Observation, digits: i32) -> Price {
    let (Some(bid), Some(ask)) = (value.bid, value.ask) else {
        return Price::AwaitingBothSides;
    };
    if bid.raw.unsigned_abs() > MAX_SAFE_INTEGER || ask.raw.unsigned_abs() > MAX_SAFE_INTEGER {
        return Price::PrecisionUnavailable;
    }
    let scale = 10f64.powi(digits);
    let bid = bid.raw as f64 / scale;
    let ask = ask.raw as f64 / scale;
    if bid <= 0.0 || ask <= 0.0 {
        Price::Nonpositive { bid, ask }
    } else if bid > ask {
        Price::Crossed { bid, ask }
    } else {
        Price::Quoted { bid, ask }
    }
}
#[derive(Serialize)]
struct QuoteView<'a> {
    symbol_id: i32,
    symbol: &'a str,
    digits: i32,
    bid_observation: Option<SideView>,
    ask_observation: Option<SideView>,
    last_server_seconds: String,
    last_raw_millisecond_component: Option<String>,
    last_command: u8,
    price: Price,
}
#[derive(Serialize)]
struct View<'a> {
    schema_version: u8,
    source: &'static str,
    freshness: &'static str,
    clock: &'static str,
    catalog_identities_count: usize,
    quotes: Vec<QuoteView<'a>>,
}

/// Tracks the latest bid/ask observation per symbol and scales it by the
/// symbol catalog's `digits`.
///
/// Feed it the symbol catalog with [`Self::sync_catalog`] and quote packets with
/// [`Self::push`]; read the result with [`Self::json`]. It makes no claim about
/// freshness and does not normalise the broker's clock. Any error from
/// [`Self::sync_catalog`] or [`Self::push`] closes it permanently. A fresh
/// value (via [`Default`]) is open with an empty catalog.
pub struct QuotePrices {
    state: Option<State>,
}

impl std::fmt::Debug for QuotePrices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = f.debug_struct("QuotePrices");
        s.field("open", &self.state.is_some());
        if let Some(state) = &self.state {
            s.field("catalog_len", &state.catalog.len())
                .field("observations", &state.observations.len());
        }
        s.finish()
    }
}
impl Default for QuotePrices {
    fn default() -> Self {
        Self {
            state: Some(State {
                catalog: BTreeMap::new(),
                observations: BTreeMap::new(),
            }),
        }
    }
}
impl QuotePrices {
    pub(crate) fn has_catalog(&self) -> Result<bool> {
        Ok(!self
            .state
            .as_ref()
            .ok_or_else(|| error("Native quote prices are closed"))?
            .catalog
            .is_empty())
    }
    /// Close the reader, discarding its contents; later calls fail.
    pub fn close(&mut self) {
        self.state = None;
    }
    /// Replace the symbol catalog (id, name, digits).
    ///
    /// Observations whose symbol was renamed, re-scaled or removed are dropped.
    ///
    /// # Errors
    ///
    /// Returns an error if the reader is closed, there are more than 5,000
    /// symbols, a name is empty, over 32 UTF-16 units or has control
    /// characters, `digits` is outside 0..=12, or a name or id is duplicated.
    /// On error the reader is left closed.
    pub fn sync_catalog(&mut self, symbols: &[Symbol]) -> Result<()> {
        let mut state = self
            .state
            .take()
            .ok_or_else(|| error("Native quote prices are closed"))?;
        if symbols.len() > MAX_RECORDS {
            return Err(error("Native quote catalog capacity exceeded"));
        }
        let mut catalog = BTreeMap::new();
        let mut names = BTreeSet::new();
        for symbol in symbols {
            if symbol.name.is_empty()
                || symbol.name.encode_utf16().count() > 32
                || symbol.name.chars().any(char::is_control)
                || !(0..=12).contains(&symbol.digits)
            {
                return Err(error("Invalid native quote catalog metadata"));
            }
            if !names.insert(symbol.name.clone()) || catalog.contains_key(&symbol.id) {
                return Err(error("Ambiguous native quote catalog"));
            }
            catalog.insert(
                symbol.id,
                Catalog {
                    name: symbol.name.clone(),
                    digits: symbol.digits,
                },
            );
        }
        // A renamed or re-scaled symbol cannot retain observations made under old metadata.
        state
            .observations
            .retain(|id, value| catalog.get(id) == Some(&value.catalog));
        state.catalog = catalog;
        self.state = Some(state);
        Ok(())
    }
    /// Apply a command-50 (live tick) or command-51 (snapshot) quote packet.
    ///
    /// For command 50 bid, ask and the millisecond component come from live
    /// fields 0, 1 and 6; for command 51 from snapshot fields 0, 3 and 26. A
    /// side present in the packet (even zero) replaces the stored side; absent
    /// sides keep their earlier value and clock.
    ///
    /// # Errors
    ///
    /// Returns an error if the reader is closed, the packet exceeds 64 KiB or
    /// fails to decode, a symbol id is outside the catalog (or does not fit
    /// `i32`), or a value does not fit `i64`. On error the reader is left
    /// closed.
    pub fn push(&mut self, body: &[u8], command: u8) -> Result<()> {
        let mut state = self
            .state
            .take()
            .ok_or_else(|| error("Native quote prices are closed"))?;
        if body.len() > 65_536 {
            return Err(error("Native quote price packet exceeds 64 KiB"));
        }
        let rows = crate::quotes::decode_quotes_bounded(body, command, MAX_RECORDS)?;
        for row in rows {
            let id =
                i32::try_from(row.symbol_id).map_err(|_| error("Native quote symbol overflow"))?;
            let catalog = state
                .catalog
                .get(&id)
                .ok_or_else(|| error("Native quote has no observed catalog identity"))?;
            let seconds =
                i64::try_from(row.seconds).map_err(|_| error("Native quote seconds overflow"))?;
            let (bid, ask, component) = if command == 50 {
                (
                    row.live_get("bid_integer"),
                    row.live_get("ask_integer"),
                    row.live_get("millisecond_component"),
                )
            } else {
                (row.field_get(0), row.field_get(3), row.field_get(26))
            };
            let exact = |value: i128| {
                i64::try_from(value).map_err(|_| error("Native quote value overflow"))
            };
            let component = component.map(exact).transpose()?;
            let value = state.observations.entry(id).or_insert_with(|| Observation {
                catalog: catalog.clone(),
                bid: None,
                ask: None,
                seconds,
                component: None,
                command,
            });
            if let Some(raw) = bid {
                value.bid = Some(Side {
                    raw: exact(raw)?,
                    seconds,
                    component,
                });
            }
            if let Some(raw) = ask {
                value.ask = Some(Side {
                    raw: exact(raw)?,
                    seconds,
                    component,
                });
            }
            value.seconds = seconds;
            value.component = component;
            value.command = command;
        }
        self.state = Some(state);
        Ok(())
    }
    /// Serialise the current observations as a JSON string (schema version 1).
    ///
    /// Each quote reports the raw integers and clocks as decimal strings plus a
    /// `price` state: `awaiting-both-sides`, `precision-unavailable` (raw value
    /// beyond 2^53 - 1), `nonpositive`, `crossed` or `quoted`. The document
    /// states `freshness` as `not-established`.
    ///
    /// # Errors
    ///
    /// Returns an error if the reader is closed or serialisation fails.
    pub fn json(&self) -> Result<String> {
        let state = self
            .state
            .as_ref()
            .ok_or_else(|| error("Native quote prices are closed"))?;
        let quotes = state
            .observations
            .iter()
            .map(|(id, value)| {
                let catalog = &value.catalog;
                QuoteView {
                    symbol_id: *id,
                    symbol: &catalog.name,
                    digits: catalog.digits,
                    bid_observation: value.bid.map(Side::view),
                    ask_observation: value.ask.map(Side::view),
                    last_server_seconds: value.seconds.to_string(),
                    last_raw_millisecond_component: value.component.map(|value| value.to_string()),
                    last_command: value.command,
                    price: price(value, catalog.digits),
                }
            })
            .collect();
        serde_json::to_string(&View {
            schema_version: 1,
            source: "native-catalog-and-quotes",
            freshness: "not-established",
            clock: "broker-reported-not-normalized",
            catalog_identities_count: state.catalog.len(),
            quotes,
        })
        .map_err(|_| error("Native quote prices could not serialize"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quotes::{QuoteInput, encode_quote};
    fn symbol(digits: i32) -> Symbol {
        let mut info = vec![0; 1952];
        info[8..10].copy_from_slice(&('X' as u16).to_le_bytes());
        info[1424..1428].copy_from_slice(&digits.to_le_bytes());
        info[1444..1448].copy_from_slice(&7i32.to_le_bytes());
        Symbol::parse(&info, &vec![0; 1228]).unwrap()
    }
    fn reader() -> QuotePrices {
        let mut reader = QuotePrices::default();
        reader.sync_catalog(&[symbol(2)]).unwrap();
        reader
    }
    fn packet(command: u8, seconds: i128, fields: &[(u32, i128)]) -> Vec<u8> {
        encode_quote(
            &QuoteInput {
                symbol_id: 7,
                seconds,
                mask: fields.iter().fold(0, |mask, (bit, _)| mask | (1u64 << bit)),
                values: fields.iter().copied().collect(),
                ..Default::default()
            },
            command,
        )
        .unwrap()
    }
    fn view(reader: &QuotePrices) -> serde_json::Value {
        serde_json::from_str(&reader.json().unwrap()).unwrap()
    }
    #[test]
    fn sparse_sides_retain_their_own_clocks_and_snapshot_uses_ask_field_three() {
        let mut prices = reader();
        prices.push(&packet(50, 10, &[(0, 12300)]), 50).unwrap();
        assert_eq!(
            view(&prices)["quotes"][0]["price"]["state"],
            "awaiting-both-sides"
        );
        prices.push(&packet(51, 11, &[(3, 12400)]), 51).unwrap();
        let value = view(&prices);
        assert_eq!(
            value["quotes"][0]["price"],
            serde_json::json!({"state":"quoted","bid":123.0,"ask":124.0})
        );
        assert_eq!(
            value["quotes"][0]["bid_observation"]["server_seconds"],
            "10"
        );
        assert_eq!(
            value["quotes"][0]["ask_observation"]["server_seconds"],
            "11"
        );
        assert_eq!(
            value["quotes"][0]["last_raw_millisecond_component"],
            serde_json::Value::Null
        );
        assert_eq!(value["freshness"], "not-established");
        assert_eq!(value["clock"], "broker-reported-not-normalized");
    }
    #[test]
    fn explicit_zero_invalidates_a_previous_positive_bid_and_crossed_prices_remain_explicit() {
        let mut prices = reader();
        prices
            .push(&packet(50, 10, &[(0, 12300), (1, 12400)]), 50)
            .unwrap();
        prices.push(&packet(50, 11, &[(0, 0)]), 50).unwrap();
        assert_eq!(
            view(&prices)["quotes"][0]["price"],
            serde_json::json!({"state":"nonpositive","bid":0.0,"ask":124.0})
        );
        prices.push(&packet(50, 12, &[(0, 12500)]), 50).unwrap();
        assert_eq!(view(&prices)["quotes"][0]["price"]["state"], "crossed");
    }
    #[test]
    fn changed_catalog_precision_clears_old_sides_and_large_raw_values_are_never_rounded() {
        let mut prices = reader();
        prices
            .push(&packet(50, 10, &[(0, 12300), (1, 12400)]), 50)
            .unwrap();
        prices.sync_catalog(&[symbol(3)]).unwrap();
        assert_eq!(view(&prices)["quotes"], serde_json::json!([]));
        prices
            .push(
                &packet(
                    50,
                    i64::MAX as i128,
                    &[(0, i64::MAX as i128), (1, i64::MAX as i128)],
                ),
                50,
            )
            .unwrap();
        let value = view(&prices);
        assert_eq!(
            value["quotes"][0]["price"]["state"],
            "precision-unavailable"
        );
        assert_eq!(
            value["quotes"][0]["bid_observation"]["raw_integer"],
            i64::MAX.to_string()
        );
    }
    #[test]
    fn unknown_identity_and_malformed_packets_close_the_price_reader() {
        let mut prices = reader();
        let input = QuoteInput {
            symbol_id: 8,
            seconds: 10,
            mask: 1,
            values: [(0, 12300)].into(),
            ..Default::default()
        };
        assert!(prices.push(&encode_quote(&input, 50).unwrap(), 50).is_err());
        assert!(prices.json().is_err());
        let mut prices = reader();
        let mut broken = packet(50, 10, &[(0, 12300)]);
        broken.pop();
        assert!(prices.push(&broken, 50).is_err());
        assert!(prices.json().is_err());
    }
}

//! Strict decoder for [`CMD_QUOTES`](crate::protocol::CMD_QUOTES) and [`CMD_TICK_STATS`](crate::protocol::CMD_TICK_STATS) packets.
//!
//! Quote prices retain source clock limitations; neither packet format grants execution authority.
use crate::browser_catalog::{CatalogSymbol, compressed_catalog};
use serde::Serialize;

/// Classified and decimal-scaled bid/ask quote state.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum Price {
    /// Either side is zero, indicating no complete two-sided quote.
    Unquoted {
        /// Scaled bid price.
        bid: f64,
        /// Scaled ask price.
        ask: f64,
    },
    /// Positive two-sided quote with `bid <= ask`.
    Quoted {
        /// Scaled bid price.
        bid: f64,
        /// Scaled ask price.
        ask: f64,
    },
    /// Positive two-sided quote with `ask < bid`.
    Crossed {
        /// Scaled bid price.
        bid: f64,
        /// Scaled ask price.
        ask: f64,
    },
}
/// Single quote entry decoded from a quote push or tick-statistics packet.
#[derive(Debug, Serialize)]
pub struct QuoteRead {
    /// Instrument symbol name resolved from the symbol catalog.
    pub symbol: String,
    /// Numeric symbol identifier carried in the packet.
    pub symbol_id: u32,
    /// Classified and scaled bid/ask price.
    pub price: Price,
    /// Server-clock timestamp in milliseconds as a decimal string for
    /// [`CMD_TICK_STATS`](crate::protocol::CMD_TICK_STATS) records, or `None`
    /// for [`CMD_QUOTES`](crate::protocol::CMD_QUOTES) pushes.
    pub server_time_ms: Option<String>,
}
/// Decoded batch of quotes from one gateway packet.
#[derive(Debug, Serialize)]
pub struct QuotePacket {
    /// Schema version of the serialized JSON document (currently `1`).
    pub schema_version: u8,
    /// Source tag (`"quote-push"` or `"tick-statistics"`).
    pub source: &'static str,
    /// Freshness marker (`"not-established"`).
    pub freshness: &'static str,
    /// Decoded quote entries in packet order.
    pub quotes: Vec<QuoteRead>,
}
/// Catalog-indexed decoder for [`CMD_QUOTES`](crate::protocol::CMD_QUOTES) and [`CMD_TICK_STATS`](crate::protocol::CMD_TICK_STATS) packets.
#[derive(Debug)]
pub struct QuoteDecoder {
    symbols: std::collections::HashMap<u32, CatalogSymbol>,
}
impl QuoteDecoder {
    /// Builds a decoder indexed by symbol id from a compressed [`CMD_SYMBOLS`](crate::protocol::CMD_SYMBOLS) catalog body.
    ///
    /// # Errors
    ///
    /// Returns an error if [`compressed_catalog`] rejects `catalog`.
    pub fn new(catalog: &[u8]) -> Result<Self, String> {
        Ok(Self {
            symbols: compressed_catalog(catalog)?
                .symbols
                .into_iter()
                .map(|symbol| (symbol.id, symbol))
                .collect(),
        })
    }
    /// Decodes a [`CMD_QUOTES`](crate::protocol::CMD_QUOTES) or [`CMD_TICK_STATS`](crate::protocol::CMD_TICK_STATS) body into a [`QuotePacket`].
    ///
    /// Raw bid and ask values are divided by `10^digits` using the symbol's catalog precision.
    ///
    /// # Errors
    ///
    /// Returns an error if `command` is neither [`CMD_QUOTES`](crate::protocol::CMD_QUOTES)
    /// nor [`CMD_TICK_STATS`](crate::protocol::CMD_TICK_STATS), if `body` is not
    /// an exact multiple of the record size or contains more than 5,000 records,
    /// if a symbol id is absent from the catalog, or if any bid or ask is
    /// negative or non-finite.
    pub fn decode(&self, body: &[u8], command: u16) -> Result<QuotePacket, String> {
        let (size, bid_offset, ask_offset, source) = match command {
            crate::protocol::CMD_QUOTES => (crate::protocol::QUOTE_SIZE, 12, 20, "quote-push"),
            crate::protocol::CMD_TICK_STATS => {
                (crate::parse::TICK_STATS_REC_SIZE, 20, 44, "tick-statistics")
            }
            _ => return Err("Unsupported quote packet command".into()),
        };
        if body.len() > 5000 * size || !body.len().is_multiple_of(size) {
            return Err("Incomplete or oversized quote packet".into());
        }
        let mut quotes = Vec::with_capacity(body.len() / size);
        for raw in body.chunks_exact(size) {
            let id = u32::from_le_bytes(raw[..4].try_into().unwrap());
            let symbol = self
                .symbols
                .get(&id)
                .ok_or("Quote symbol is absent from the loaded catalog")?;
            let scale = 10f64.powi(symbol.digits as i32);
            let bid =
                f64::from_le_bytes(raw[bid_offset..bid_offset + 8].try_into().unwrap()) / scale;
            let ask =
                f64::from_le_bytes(raw[ask_offset..ask_offset + 8].try_into().unwrap()) / scale;
            if !bid.is_finite() || !ask.is_finite() || bid < 0. || ask < 0. {
                return Err("Invalid quote amounts".into());
            }
            let price = if bid == 0. || ask == 0. {
                Price::Unquoted { bid, ask }
            } else if ask < bid {
                Price::Crossed { bid, ask }
            } else {
                Price::Quoted { bid, ask }
            };
            let server_time_ms = if command == crate::protocol::CMD_TICK_STATS {
                Some(i64::from_le_bytes(raw[208..216].try_into().unwrap()).to_string())
            } else {
                None
            };
            quotes.push(QuoteRead {
                symbol: symbol.name.clone(),
                symbol_id: id,
                price,
                server_time_ms,
            });
        }
        Ok(QuotePacket {
            schema_version: 1,
            source,
            freshness: "not-established",
            quotes,
        })
    }
    /// Decodes a quote packet with [`Self::decode`] and serializes it as compact JSON.
    ///
    /// # Errors
    ///
    /// Returns an error if [`Self::decode`] fails or if JSON serialization fails.
    pub fn json(&self, body: &[u8], command: u16) -> Result<String, String> {
        serde_json::to_string(&self.decode(body, command)?)
            .map_err(|_| "Quote read encoding failed".into())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn decoder() -> QuoteDecoder {
        QuoteDecoder {
            symbols: [(
                94,
                CatalogSymbol {
                    name: "X".into(),
                    id: 94,
                    digits: 3,
                    calc_mode: 0,
                    point: 0.001,
                    full_spec: false,
                },
            )]
            .into_iter()
            .collect(),
        }
    }
    fn raw(size: usize, bid_offset: usize, ask_offset: usize, bid: f64, ask: f64) -> Vec<u8> {
        let mut raw = vec![0; size];
        raw[..4].copy_from_slice(&94u32.to_le_bytes());
        raw[bid_offset..bid_offset + 8].copy_from_slice(&bid.to_le_bytes());
        raw[ask_offset..ask_offset + 8].copy_from_slice(&ask.to_le_bytes());
        raw
    }
    #[test]
    fn sources_scale_prices_without_inventing_broker_time_or_freshness() {
        let decoded = decoder()
            .decode(&raw(50, 12, 20, 123_000., 124_000.), 8)
            .unwrap();
        match &decoded.quotes[0].price {
            Price::Quoted { bid, ask } => assert_eq!((*bid, *ask), (123., 124.)),
            other => panic!("{other:?}"),
        }
        assert_eq!(decoded.quotes[0].server_time_ms, None);
        assert_eq!(decoded.freshness, "not-established");
        let mut stats = raw(274, 20, 44, 123_000., 124_000.);
        stats[208..216].copy_from_slice(&i64::MAX.to_le_bytes());
        assert_eq!(
            decoder().decode(&stats, 17).unwrap().quotes[0].server_time_ms,
            Some(i64::MAX.to_string())
        );
    }
    #[test]
    fn unquoted_and_crossed_prices_remain_explicit_and_malformed_packets_refuse() {
        assert!(matches!(
            decoder()
                .decode(&raw(50, 12, 20, 0., 124_000.), 8)
                .unwrap()
                .quotes[0]
                .price,
            Price::Unquoted { .. }
        ));
        assert!(matches!(
            decoder()
                .decode(&raw(50, 12, 20, 124_000., 123_000.), 8)
                .unwrap()
                .quotes[0]
                .price,
            Price::Crossed { .. }
        ));
        for amount in [f64::NAN, f64::INFINITY, -1.] {
            assert!(
                decoder()
                    .json(&raw(50, 12, 20, amount, 124_000.), 8)
                    .is_err()
            );
        }
        assert!(decoder().decode(&[0; 49], 8).is_err());
        assert!(decoder().decode(&[0; 50], 8).is_err());
        assert!(decoder().decode(&[], 12).is_err());
    }
}

//! Bounded M1 history reads, with exact broker times and volume counters.
use crate::{ProtocolError, Result, bars::Bar};
use serde::Serialize;
use std::collections::BTreeMap;

pub(crate) fn valid_symbol(symbol: &str) -> Result<()> {
    if symbol.is_empty()
        || symbol.encode_utf16().count() > 32
        || symbol.chars().any(char::is_control)
    {
        return Err(ProtocolError::new("native history symbol invalid"));
    }
    Ok(())
}

#[derive(Serialize)]
struct Candle {
    server_seconds: String,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    tick_volume: String,
    real_volume: String,
    spread: i32,
}

#[derive(Serialize)]
struct History<'a> {
    schema_version: u8,
    source: &'static str,
    symbol: &'a str,
    timeframe: &'static str,
    closure: &'static str,
    freshness: &'static str,
    candles: Vec<Candle>,
}

fn project(symbol: &str, bars: impl IntoIterator<Item = Bar>) -> Result<String> {
    let candles = bars
        .into_iter()
        .map(|bar| {
            if [bar.open, bar.high, bar.low, bar.close]
                .iter()
                .any(|value| !value.is_finite())
                || bar.low > bar.open.min(bar.close)
                || bar.high < bar.open.max(bar.close)
            {
                return Err(ProtocolError::new("native candle prices invalid"));
            }
            Ok(Candle {
                server_seconds: bar.time.to_string(),
                open: bar.open,
                high: bar.high,
                low: bar.low,
                close: bar.close,
                tick_volume: bar.tick_volume.to_string(),
                real_volume: bar.real_volume.to_string(),
                spread: bar.spread,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    serde_json::to_string(&History {
        schema_version: 1,
        source: "native-history",
        symbol,
        timeframe: "M1",
        closure: "not-established",
        freshness: "not-established",
        candles,
    })
    .map_err(|_| ProtocolError::new("native history serialization failed"))
}

/// A history response is not evidence that its last candle has closed, or that
/// server timestamps are UTC. The original request symbol is checked separately.
pub fn history_json(body: &[u8], symbol: &str) -> Result<String> {
    valid_symbol(symbol)?;
    if body.len() > 4 * 1024 * 1024 {
        return Err(ProtocolError::new("native history packet exceeds 4 MiB"));
    }
    let groups = crate::bars::decode_bar_history_bounded(body, 50_000)?;
    let mut bars = BTreeMap::new();
    for group in groups {
        if group.symbol != symbol {
            return Err(ProtocolError::new(
                "native history response symbol mismatch",
            ));
        }
        for bar in group.bars {
            bars.insert(bar.time, bar);
        }
    }
    project(symbol, bars.into_values())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn broker_times_and_volumes_remain_exact_without_closure_claim() {
        let bar = Bar {
            time: i64::MAX,
            open: -3.0,
            high: -1.0,
            low: -4.0,
            close: -2.0,
            tick_volume: u64::MAX,
            real_volume: u64::MAX,
            spread: -1,
        };
        let value: Value = serde_json::from_str(&project("X", [bar.clone()]).unwrap()).unwrap();
        assert_eq!(value["candles"][0]["server_seconds"], i64::MAX.to_string());
        assert_eq!(value["candles"][0]["tick_volume"], u64::MAX.to_string());
        assert_eq!(value["closure"], "not-established");
        assert_eq!(value["timeframe"], "M1");
        assert!(
            project(
                "X",
                [Bar {
                    high: -5.0,
                    ..bar.clone()
                }]
            )
            .is_err()
        );
        assert!(
            project(
                "X",
                [Bar {
                    close: f64::NAN,
                    ..bar
                }]
            )
            .is_err()
        );
    }

    #[test]
    fn invalid_request_symbols_and_oversized_packets_are_refused() {
        for symbol in ["", "X\0Y", "X\nY", "01234567890123456789012345678901XXX"] {
            assert!(history_json(&[], symbol).is_err());
        }
        assert!(history_json(&vec![0; 4 * 1024 * 1024 + 1], "X").is_err());
    }
}

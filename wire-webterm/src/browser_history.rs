//! Strict command-11 candle reads. Request context is not broker identity proof.
use serde::Serialize;
use std::collections::BTreeMap;

fn context(symbol: &str, timeframe: &str) -> Result<(), String> {
    if symbol.is_empty()
        || symbol.encode_utf16().count() > 32
        || symbol.chars().any(char::is_control)
    {
        return Err("web history symbol invalid".into());
    }
    if !matches!(timeframe, "M1" | "M5" | "M15" | "M30" | "H1" | "H4" | "D1") {
        return Err("web history timeframe invalid".into());
    }
    Ok(())
}

pub fn request(symbol: &str, timeframe: &str, from: i32, to: i32) -> Result<Vec<u8>, String> {
    context(symbol, timeframe)?;
    if from < 0 || from >= to {
        return Err("web history interval invalid".into());
    }
    Ok(crate::protocol::pack_rates_req(symbol, timeframe, from, to))
}

#[derive(Serialize)]
struct Candle {
    server_seconds: String,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume_units: String,
}

#[derive(Serialize)]
struct History<'a> {
    schema_version: u8,
    source: &'static str,
    requested_symbol: &'a str,
    requested_timeframe: &'a str,
    closure: &'static str,
    freshness: &'static str,
    candles: Vec<Candle>,
}

pub fn history_json(body: &[u8], symbol: &str, timeframe: &str) -> Result<String, String> {
    context(symbol, timeframe)?;
    if !body.len().is_multiple_of(48) || body.len() / 48 > 50_000 {
        return Err("web history packet length invalid".into());
    }
    let mut candles = BTreeMap::new();
    for row in body.as_chunks::<48>().0 {
        let time = i32::from_le_bytes(row[..4].try_into().unwrap());
        let price = |offset| f64::from_le_bytes(row[offset..offset + 8].try_into().unwrap());
        let (open, high, low, close) = (price(4), price(12), price(20), price(28));
        let volume = i64::from_le_bytes(row[36..44].try_into().unwrap());
        if [open, high, low, close].iter().any(|p| !p.is_finite())
            || low > open.min(close)
            || high < open.max(close)
            || volume < 0
        {
            return Err("web history candle values invalid".into());
        }
        let candle = Candle {
            server_seconds: time.to_string(),
            open,
            high,
            low,
            close,
            volume_units: volume.to_string(),
        };
        if candles.insert(time, candle).is_some() {
            return Err("web history duplicate candle time".into());
        }
    }
    serde_json::to_string(&History {
        schema_version: 1,
        source: "webterminal-history",
        requested_symbol: symbol,
        requested_timeframe: timeframe,
        closure: "not-established",
        freshness: "not-established",
        candles: candles.into_values().collect(),
    })
    .map_err(|_| "web history serialization failed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn row(time: i32) -> Vec<u8> {
        let mut row = vec![0; 48];
        row[..4].copy_from_slice(&time.to_le_bytes());
        for (offset, value) in [(4, 100f64), (12, 102.0), (20, 99.0), (28, 101.0)] {
            row[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        row[36..44].copy_from_slice(&i64::MAX.to_le_bytes());
        row
    }

    #[test]
    fn exact_clock_and_volume_are_preserved_and_sorted_without_closure_claim() {
        let mut body = row(i32::MAX);
        body.extend(row(1));
        let value: Value = serde_json::from_str(&history_json(&body, "X", "H4").unwrap()).unwrap();
        assert_eq!(value["candles"][0]["server_seconds"], "1");
        assert_eq!(value["candles"][1]["volume_units"], i64::MAX.to_string());
        assert_eq!(value["requested_timeframe"], "H4");
        assert_eq!(value["closure"], "not-established");
        let req = request("X", "H4", 1, i32::MAX).unwrap();
        assert_eq!(u16::from_le_bytes(req[64..66].try_into().unwrap()), 16388);
        assert!(request("X", "unsupported", 1, 2).is_err());
        assert!(request("X", "M1", 2, 1).is_err());
    }

    #[test]
    fn partial_duplicate_nonfinite_negative_volume_and_oversized_reads_are_refused() {
        let good = row(1);
        assert!(history_json(&good[..47], "X", "M1").is_err());
        let mut duplicate = good.clone();
        duplicate.extend(&good);
        assert!(history_json(&duplicate, "X", "M1").is_err());
        for (offset, bytes) in [
            (4, f64::NAN.to_le_bytes()),
            (12, 98f64.to_le_bytes()),
            (36, (-1i64).to_le_bytes()),
        ] {
            let mut malformed = good.clone();
            malformed[offset..offset + 8].copy_from_slice(&bytes);
            assert!(history_json(&malformed, "X", "M1").is_err());
        }
        assert!(history_json(&vec![0; 48 * 50_001], "X", "M1").is_err());
    }
}

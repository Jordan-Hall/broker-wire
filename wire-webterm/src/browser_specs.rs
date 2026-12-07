//! Strict [`CMD_SYMBOL_INFO`](crate::protocol::CMD_SYMBOL_INFO) (command 18) request builder and decoder.
//!
//! Full command-18 records are validated against an immutable symbol catalog selection.
use crate::browser_reads::fixed_text;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// Catalog-bound builder and validator for a [`CMD_SYMBOL_INFO`](crate::protocol::CMD_SYMBOL_INFO) request/response pair.
#[derive(Debug)]
pub struct SpecRead {
    requested: Vec<crate::browser_catalog::CatalogSymbol>,
}

#[derive(Serialize)]
struct Spec {
    name: String,
    id: u32,
    digits: u32,
    point: f64,
    base_currency: String,
    profit_currency: String,
    margin_currency: String,
    broker_tick_value: f64,
    tick_size: f64,
    contract_size: f64,
    calc_mode: u32,
    trade_mode: u32,
    stops_level: u32,
    freeze_level: u32,
    execution_mode: u32,
    filling_flags: u32,
    min_volume_units: String,
    max_volume_units: String,
    volume_step_units: String,
    full_spec: bool,
}

#[derive(Serialize)]
struct Specs {
    schema_version: u8,
    source: &'static str,
    freshness: &'static str,
    tick_value_context: &'static str,
    symbols: Vec<Spec>,
}

impl SpecRead {
    /// Validates a JSON array of 1 to 64 unique symbol names against a compressed
    /// [`CMD_SYMBOLS`](crate::protocol::CMD_SYMBOLS) catalog and records their expected identity metadata.
    ///
    /// # Errors
    ///
    /// Returns an error if `names_json` exceeds 8,192 bytes or is not a valid
    /// JSON array of strings, if fewer than 1 or more than 64 symbols are
    /// selected, if [`crate::browser_catalog::compressed_catalog`] rejects
    /// `catalog`, or if any requested symbol is unknown or duplicated.
    pub fn new(catalog: &[u8], names_json: &str) -> Result<Self, String> {
        if names_json.len() > 8192 {
            return Err("Symbol selection exceeds maximum".into());
        }
        let names: Vec<String> =
            serde_json::from_str(names_json).map_err(|_| "Invalid symbol selection")?;
        if names.is_empty() || names.len() > 64 {
            return Err("Select between one and 64 catalog symbols".into());
        }
        let mut catalog: HashMap<String, _> = crate::browser_catalog::compressed_catalog(catalog)?
            .symbols
            .into_iter()
            .map(|symbol| (symbol.name.clone(), symbol))
            .collect();
        let requested = names
            .into_iter()
            .map(|name| {
                catalog
                    .remove(&name)
                    .ok_or_else(|| "Unknown or duplicate catalog symbol".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { requested })
    }
    /// Builds the [`CMD_SYMBOL_INFO`](crate::protocol::CMD_SYMBOL_INFO) request body:
    /// a little-endian `u32` count followed by the selected symbol ids.
    pub fn request(&self) -> Vec<u8> {
        let mut body = (self.requested.len() as u32).to_le_bytes().to_vec();
        for symbol in &self.requested {
            body.extend(symbol.id.to_le_bytes());
        }
        body
    }
    /// Validates a [`CMD_SYMBOL_INFO`](crate::protocol::CMD_SYMBOL_INFO) response body against the
    /// bound catalog selection and serializes the decoded specifications as compact JSON.
    ///
    /// # Errors
    ///
    /// Returns an error if `body` length or record stride (`1896..=8192` bytes
    /// per record) is invalid, if the record count does not match the selection,
    /// if any record has an unrequested, duplicated, or mismatched symbol id,
    /// name, digits, or calculation mode, if text fields fail validation, if
    /// floating-point fields are negative or non-finite, if `point` is
    /// non-positive or disagrees with the catalog point, if volume bounds are
    /// invalid (`min > max` or `step == 0`), or if JSON serialization fails.
    pub fn json(&self, body: &[u8]) -> Result<String, String> {
        if body.len() < 4 || body.len() > 4 + 64 * 8192 {
            return Err("Symbol specification length invalid".into());
        }
        let count = u32::from_le_bytes(body[..4].try_into().unwrap()) as usize;
        if count != self.requested.len() || !(body.len() - 4).is_multiple_of(count) {
            return Err("Symbol specification count mismatch".into());
        }
        let stride = (body.len() - 4) / count;
        if !(1896..=8192).contains(&stride) {
            return Err("Symbol specification record size invalid".into());
        }
        let expected: HashMap<_, _> = self
            .requested
            .iter()
            .map(|symbol| (symbol.id, symbol))
            .collect();
        let mut seen = HashSet::new();
        let mut symbols = Vec::with_capacity(count);
        for row in body[4..].chunks_exact(stride) {
            let u32_at = |offset| u32::from_le_bytes(row[offset..offset + 4].try_into().unwrap());
            let u64_at = |offset| u64::from_le_bytes(row[offset..offset + 8].try_into().unwrap());
            let f64_at = |offset| f64::from_le_bytes(row[offset..offset + 8].try_into().unwrap());
            let name = fixed_text(&row[..64])?;
            let id = u32_at(1412);
            let selected = expected
                .get(&id)
                .ok_or("Unrequested symbol specification")?;
            let digits = u32_at(1392);
            let calc_mode = u32_at(1468);
            if name != selected.name
                || digits != selected.digits
                || calc_mode != selected.calc_mode
                || !seen.insert(id)
            {
                return Err("Symbol specification catalog identity mismatch".into());
            }
            let (point, broker_tick_value, tick_size, contract_size) =
                (f64_at(1396), f64_at(1440), f64_at(1448), f64_at(1456));
            let (minimum, maximum, step) = (u64_at(1872), u64_at(1880), u64_at(1888));
            if [point, broker_tick_value, tick_size, contract_size]
                .iter()
                .any(|value| !value.is_finite() || *value < 0.0)
                || point <= 0.0
                || (point - selected.point).abs() > selected.point * 1e-10
                || minimum > maximum
                || step == 0
            {
                return Err("Symbol specification values invalid".into());
            }
            symbols.push(Spec {
                name,
                id,
                digits,
                point,
                base_currency: fixed_text(&row[1276..1308])?,
                profit_currency: fixed_text(&row[1308..1340])?,
                margin_currency: fixed_text(&row[1340..1372])?,
                broker_tick_value,
                tick_size,
                contract_size,
                calc_mode,
                trade_mode: u32_at(1800),
                stops_level: u32_at(1804),
                freeze_level: u32_at(1808),
                execution_mode: u32_at(1812),
                filling_flags: u32_at(1816),
                min_volume_units: minimum.to_string(),
                max_volume_units: maximum.to_string(),
                volume_step_units: step.to_string(),
                full_spec: true,
            });
        }
        serde_json::to_string(&Specs {
            schema_version: 1,
            source: "symbol-info",
            freshness: "not-established",
            tick_value_context: "broker-reported",
            symbols,
        })
        .map_err(|_| "Symbol specification serialization failed".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn catalog() -> Vec<u8> {
        let mut raw = vec![0; 530];
        raw[..4].copy_from_slice(&1u32.to_le_bytes());
        raw[4..6].copy_from_slice(&88u16.to_le_bytes());
        raw[196..200].copy_from_slice(&2u32.to_le_bytes());
        raw[200..204].copy_from_slice(&7u32.to_le_bytes());
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&raw).unwrap();
        let mut body = vec![0; 4];
        body.extend(encoder.finish().unwrap());
        body
    }
    fn record() -> Vec<u8> {
        let mut body = vec![0; 4 + 3068];
        body[..4].copy_from_slice(&1u32.to_le_bytes());
        let row = &mut body[4..];
        row[..2].copy_from_slice(&88u16.to_le_bytes());
        row[1392..1396].copy_from_slice(&2u32.to_le_bytes());
        row[1412..1416].copy_from_slice(&7u32.to_le_bytes());
        for (offset, value) in [(1396, 0.01f64), (1440, 2.0), (1448, 0.01), (1456, 100.0)] {
            row[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        for (offset, value) in [(1872, 1u64), (1880, u64::MAX), (1888, 1u64)] {
            row[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        body
    }
    #[test]
    fn request_and_exact_full_volume_are_catalog_bound() {
        let read = SpecRead::new(&catalog(), r#"["X"]"#).unwrap();
        assert_eq!(read.request(), [1, 0, 0, 0, 7, 0, 0, 0]);
        let value: serde_json::Value =
            serde_json::from_str(&read.json(&record()).unwrap()).unwrap();
        assert_eq!(
            value["symbols"][0]["max_volume_units"],
            u64::MAX.to_string()
        );
        assert_eq!(value["symbols"][0]["full_spec"], true);
        assert_eq!(value["tick_value_context"], "broker-reported");
        for names in [r#"[]"#, r#"["X","X"]"#, r#"["UNKNOWN"]"#] {
            assert!(SpecRead::new(&catalog(), names).is_err());
        }
    }
    #[test]
    fn corrupt_or_changed_specs_never_promote_a_partial_reply() {
        let read = SpecRead::new(&catalog(), r#"["X"]"#).unwrap();
        let valid = record();
        assert!(read.json(&valid[..1899]).is_err());
        for (offset, bytes) in [
            (1412, 8u64.to_le_bytes()),
            (1396, f64::NAN.to_le_bytes()),
            (1888, 0u64.to_le_bytes()),
        ] {
            let mut corrupt = valid.clone();
            corrupt[4 + offset..4 + offset + 8].copy_from_slice(&bytes);
            assert!(read.json(&corrupt).is_err());
        }
        let mut count = valid;
        count[..4].copy_from_slice(&2u32.to_le_bytes());
        assert!(read.json(&count).is_err());
    }
}

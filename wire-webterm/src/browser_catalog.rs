//! Bounded symbol catalog decoding for [`CMD_SYMBOLS`](crate::protocol::CMD_SYMBOLS) responses.
//!
//! Catalog precision is not a full trade specification; request
//! [`CMD_SYMBOL_INFO`](crate::protocol::CMD_SYMBOL_INFO) through
//! [`crate::browser_specs::SpecRead`] for contract and volume limits.
use crate::browser_reads::fixed_text;
use serde::Serialize;
const MAX_SYMBOLS: usize = 5000;
const MAX_BYTES: usize = 4 + MAX_SYMBOLS * crate::parse::SYMBOL_LIST_REC_SIZE;

/// Summary entry for one instrument decoded from the gateway symbol catalog.
#[derive(Debug, Serialize)]
pub struct CatalogSymbol {
    /// Non-empty unique instrument symbol name.
    pub name: String,
    /// Unique numeric symbol identifier used in quote and specification commands.
    pub id: u32,
    /// Number of decimal price places (`0..=12`).
    pub digits: u32,
    /// Instrument margin calculation mode code.
    pub calc_mode: u32,
    /// Price point size derived as `10^(-digits)`.
    pub point: f64,
    /// Always `false` for entries decoded from the summary catalog.
    pub full_spec: bool,
}
/// Decoded [`CMD_SYMBOLS`](crate::protocol::CMD_SYMBOLS) catalog document.
#[derive(Debug, Serialize)]
pub struct SymbolCatalog {
    /// Schema version of the serialized JSON document (currently `1`).
    pub schema_version: u8,
    /// Decoded symbol summary entries.
    pub symbols: Vec<CatalogSymbol>,
}
/// Decodes an uncompressed symbol catalog consisting of a `u32` count and fixed-size [`SYMBOL_LIST_REC_SIZE`](crate::parse::SYMBOL_LIST_REC_SIZE)-byte records.
///
/// # Errors
///
/// Returns an error if `raw` is shorter than 4 bytes or exceeds the maximum
/// catalog byte bound, if the symbol count exceeds 5,000 or does not match the
/// exact payload length, if any symbol name is empty or fails text validation,
/// if `digits` exceeds `12`, or if any symbol name or id is duplicated.
pub fn raw_catalog(raw: &[u8]) -> Result<SymbolCatalog, String> {
    if raw.len() < 4 || raw.len() > MAX_BYTES {
        return Err("Invalid symbol catalog length".into());
    }
    let count = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    if count > MAX_SYMBOLS || raw.len() != 4 + count * crate::parse::SYMBOL_LIST_REC_SIZE {
        return Err("Incomplete symbol catalog".into());
    }
    let mut symbols = Vec::with_capacity(count);
    let mut names = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    for rec in raw[4..]
        .as_chunks::<{ crate::parse::SYMBOL_LIST_REC_SIZE }>()
        .0
    {
        let name = fixed_text(&rec[..64])?;
        let digits = u32::from_le_bytes(rec[192..196].try_into().unwrap());
        let id = u32::from_le_bytes(rec[196..200].try_into().unwrap());
        if name.is_empty() || digits > 12 || !names.insert(name.clone()) || !ids.insert(id) {
            return Err("Invalid or duplicate symbol catalog identity".into());
        }
        let calc_mode = u32::from_le_bytes(rec[456..460].try_into().unwrap());
        symbols.push(CatalogSymbol {
            name,
            id,
            digits,
            calc_mode,
            point: 10f64.powi(-(digits as i32)),
            full_spec: false,
        });
    }
    Ok(SymbolCatalog {
        schema_version: 1,
        symbols,
    })
}
/// Decompresses a [`CMD_SYMBOLS`](crate::protocol::CMD_SYMBOLS) response body (accepting zlib or raw deflate after the 4-byte prefix) and decodes it with [`raw_catalog`].
///
/// # Errors
///
/// Returns an error if `body` is shorter than 5 bytes or exceeds the maximum
/// byte bound, if decompression fails, exceeds the expanded size bound, or
/// leaves trailing compressed bytes, or if [`raw_catalog`] rejects the payload.
pub fn compressed_catalog(body: &[u8]) -> Result<SymbolCatalog, String> {
    if body.len() < 5 || body.len() > MAX_BYTES {
        return Err("Invalid compressed symbol catalog length".into());
    }
    let inflate = |zlib| -> Result<Vec<u8>, String> {
        let mut raw = Vec::with_capacity(MAX_BYTES + 1);
        let mut decoder = flate2::Decompress::new(zlib);
        let status = decoder
            .decompress_vec(&body[4..], &mut raw, flate2::FlushDecompress::Finish)
            .map_err(|_| "Invalid compressed symbol catalog")?;
        if status != flate2::Status::StreamEnd
            || raw.len() > MAX_BYTES
            || decoder.total_in() as usize != body.len() - 4
        {
            return Err("Invalid symbol catalog compression boundary".into());
        }
        Ok(raw)
    };
    let raw = inflate(true).or_else(|_| inflate(false))?;
    raw_catalog(&raw)
}
/// Decompresses and decodes a [`CMD_SYMBOLS`](crate::protocol::CMD_SYMBOLS) catalog with [`compressed_catalog`] and serializes it as compact JSON.
///
/// # Errors
///
/// Returns an error if [`compressed_catalog`] fails or if JSON serialization fails.
pub fn catalog_json(body: &[u8]) -> Result<String, String> {
    serde_json::to_string(&compressed_catalog(body)?)
        .map_err(|_| "Symbol catalog encoding failed".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn raw() -> Vec<u8> {
        let mut raw = 1u32.to_le_bytes().to_vec();
        let mut rec = vec![0; crate::parse::SYMBOL_LIST_REC_SIZE];
        rec[..2].copy_from_slice(&('X' as u16).to_le_bytes());
        rec[192..196].copy_from_slice(&3u32.to_le_bytes());
        rec[196..200].copy_from_slice(&94u32.to_le_bytes());
        raw.extend(rec);
        raw
    }
    fn compressed(raw: &[u8], zlib: bool) -> Vec<u8> {
        let mut body = vec![0; 4];
        if zlib {
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(raw).unwrap();
            body.extend(encoder.finish().unwrap());
        } else {
            let mut encoder =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(raw).unwrap();
            body.extend(encoder.finish().unwrap());
        }
        body
    }
    #[test]
    fn both_compression_forms_preserve_catalog_without_inventing_trade_specs() {
        for zlib in [true, false] {
            let catalog = compressed_catalog(&compressed(&raw(), zlib)).unwrap();
            let symbol = &catalog.symbols[0];
            assert_eq!(
                (
                    symbol.name.as_str(),
                    symbol.id,
                    symbol.digits,
                    symbol.point,
                    symbol.full_spec
                ),
                ("X", 94, 3, 0.001, false)
            );
        }
    }
    #[test]
    fn malformed_duplicate_and_overexpanded_catalogs_are_refused() {
        let source = raw();
        assert!(raw_catalog(&source[..source.len() - 1]).is_err());
        let mut duplicate = source.clone();
        duplicate[..4].copy_from_slice(&2u32.to_le_bytes());
        duplicate.extend(&source[4..]);
        assert!(raw_catalog(&duplicate).is_err());
        let mut invalid = source;
        invalid[4 + 192..4 + 196].copy_from_slice(&13u32.to_le_bytes());
        assert!(raw_catalog(&invalid).is_err());
        let mut trailing = compressed(&raw(), true);
        trailing.push(0);
        assert!(compressed_catalog(&trailing).is_err());
        let mut truncated = compressed(&raw(), true);
        truncated.pop();
        assert!(compressed_catalog(&truncated).is_err());
        assert!(compressed_catalog(&compressed(&vec![0; MAX_BYTES + 1], true)).is_err());
    }
}

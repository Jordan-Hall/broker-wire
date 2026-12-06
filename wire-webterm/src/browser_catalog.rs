//! Bounded symbol catalog decoding. Catalog precision is not a full trade specification.
use crate::browser_reads::fixed_text;
use serde::Serialize;
const MAX_SYMBOLS: usize = 5000;
const MAX_BYTES: usize = 4 + MAX_SYMBOLS * crate::parse::SYMBOL_LIST_REC_SIZE;

#[derive(Debug, Serialize)]
pub struct CatalogSymbol {
    pub name: String,
    pub id: u32,
    pub digits: u32,
    pub calc_mode: u32,
    pub point: f64,
    pub full_spec: bool,
}
#[derive(Debug, Serialize)]
pub struct SymbolCatalog {
    pub schema_version: u8,
    pub symbols: Vec<CatalogSymbol>,
}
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

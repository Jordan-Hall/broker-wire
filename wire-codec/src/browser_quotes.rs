//! Exact sparse broker quote observations, without execution or freshness claims.
use crate::{ProtocolError, Result};
use serde::Serialize;

#[derive(Serialize)]
struct Field {
    bit: u32,
    value: String,
}

#[derive(Serialize)]
struct Observation {
    symbol_id: i32,
    server_seconds: String,
    mask: String,
    fields: Vec<Field>,
    extensions: Vec<Field>,
    additional_masks: Option<Vec<Field>>,
}

#[derive(Serialize)]
struct Packet {
    schema_version: u8,
    command: u8,
    freshness: &'static str,
    observations: Vec<Observation>,
}

fn fields(values: impl IntoIterator<Item = (u32, i128)>) -> Vec<Field> {
    values
        .into_iter()
        .map(|(bit, value)| Field {
            bit,
            value: value.to_string(),
        })
        .collect()
}

/// Values remain raw decimal strings. An absent mask bit never supplies zero or
/// carries a previous price; consumers need an independently validated catalog.
pub fn quote_observations_json(body: &[u8], command: u8) -> Result<String> {
    if body.len() > 65_536 {
        return Err(ProtocolError::new("native quote packet exceeds 64 KiB"));
    }
    let rows = crate::quotes::decode_quotes_bounded(body, command, 5_000)?;
    let observations = rows
        .into_iter()
        .map(|row| {
            let values = if command == 50 {
                crate::quotes::LIVE_FIELDS
                    .into_iter()
                    .filter_map(|(bit, name, _, _)| row.live_get(name).map(|value| (bit, value)))
                    .collect()
            } else {
                row.fields.clone()
            };
            Observation {
                symbol_id: row.symbol_id as i32,
                server_seconds: row.seconds.to_string(),
                mask: row.mask.to_string(),
                fields: fields(values),
                extensions: fields(row.extensions),
                additional_masks: row.additional_masks.map(fields),
            }
        })
        .collect();
    serde_json::to_string(&Packet {
        schema_version: 1,
        command,
        freshness: "not-established",
        observations,
    })
    .map_err(|_| ProtocolError::new("native quote serialization failed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quotes::{QuoteInput, encode_quote};
    use serde_json::Value;

    #[test]
    fn sparse_zero_and_u64_extension_remain_exact() {
        let input = QuoteInput {
            symbol_id: 7,
            seconds: i64::MAX as i128,
            mask: 1 | (1u64 << 63),
            values: [(0, 0), (63, u64::MAX as i128)].into(),
            ..Default::default()
        };
        let body = encode_quote(&input, 50).unwrap();
        let value: Value =
            serde_json::from_str(&quote_observations_json(&body, 50).unwrap()).unwrap();
        let row = &value["observations"][0];
        assert_eq!(row["server_seconds"], i64::MAX.to_string());
        assert_eq!(row["fields"], serde_json::json!([{"bit": 0, "value": "0"}]));
        assert_eq!(row["extensions"][0]["value"], u64::MAX.to_string());
        assert!(row.get("time_ms").is_none());
        assert_eq!(value["freshness"], "not-established");
        assert!(quote_observations_json(&body[..body.len() - 2], 50).is_err());
    }

    #[test]
    fn snapshot_order_and_repeated_extension_masks_are_preserved() {
        let input = QuoteInput {
            symbol_id: -1,
            seconds: -9,
            mask: (1u64 << 26) | (1u64 << 27) | (1u64 << 63),
            values: [(26, 10), (27, 20), (63, 30)].into(),
            additional_masks: [(63, 40)].into(),
        };
        let value: Value = serde_json::from_str(
            &quote_observations_json(&encode_quote(&input, 51).unwrap(), 51).unwrap(),
        )
        .unwrap();
        let row = &value["observations"][0];
        assert_eq!(row["symbol_id"], -1);
        assert_eq!(row["fields"][0]["bit"], 27);
        assert_eq!(row["additional_masks"][0]["value"], "40");
        assert!(quote_observations_json(&[], 49).is_err());
        assert!(quote_observations_json(&vec![0; 65_537], 50).is_err());
    }
}

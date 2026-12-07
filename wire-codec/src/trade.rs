//! The canonical 800-byte trade request record and its signed payload.
//!
//! The record is a fixed, contiguous struct (`TRADE_FIELDS`). A signed trade
//! payload is a `0x00` selector, the 800-byte record, then TLV 85 carrying the
//! HMAC-SHA256 of the record under the 32-byte trade key. Opaque spans are
//! carried verbatim; this is serialization only — nothing is transmitted.

use crate::error::{ProtocolError, Result};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Wire type of one trade-record field. All numbers are little-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Signed 32-bit integer (4 bytes).
    I32,
    /// Signed 64-bit integer (8 bytes).
    I64,
    /// Unsigned 64-bit integer (8 bytes).
    U64,
    /// IEEE-754 double (8 bytes).
    F64,
    /// A fixed run of this many raw bytes.
    Bytes(usize),
}

impl Kind {
    fn size(&self) -> usize {
        match self {
            Kind::I32 => 4,
            Kind::I64 | Kind::U64 | Kind::F64 => 8,
            Kind::Bytes(n) => *n,
        }
    }
}

/// Field order and types of the trade record, contiguous, totalling 800 bytes.
///
/// Fields named `opaque_*`, `text_*` and `unknown_*` have no assigned meaning
/// here and are carried through verbatim.
pub const TRADE_FIELDS: [(&str, Kind); 34] = [
    ("request_id", Kind::I32),
    ("opaque_016", Kind::Bytes(64)),
    ("trade_type", Kind::I32),
    ("login", Kind::U64),
    ("opaque_017", Kind::Bytes(72)),
    ("transfer_login", Kind::U64),
    ("text_018", Kind::Bytes(128)),
    ("symbol", Kind::Bytes(64)),
    ("volume_units", Kind::U64),
    ("unknown_01a", Kind::I64),
    ("digits", Kind::I32),
    ("unknown_01b", Kind::I64),
    ("opaque_01c", Kind::Bytes(20)),
    ("order_ticket", Kind::I64),
    ("opaque_01d", Kind::Bytes(64)),
    ("unknown_01e", Kind::I64),
    ("expiration_time", Kind::I64),
    ("order_type", Kind::I32),
    ("fill_policy", Kind::I32),
    ("expiration_type", Kind::I32),
    ("flags", Kind::I64),
    ("placed_type", Kind::I32),
    ("opaque_01f", Kind::Bytes(16)),
    ("price", Kind::F64),
    ("stop_limit_price", Kind::F64),
    ("stop_loss", Kind::F64),
    ("take_profit", Kind::F64),
    ("deviation", Kind::U64),
    ("opaque_020", Kind::Bytes(32)),
    ("expert_id", Kind::I64),
    ("comment", Kind::Bytes(64)),
    ("position_ticket", Kind::I64),
    ("opposite_position_ticket", Kind::I64),
    ("opaque_021", Kind::Bytes(112)),
];

/// Total serialized size of the trade record.
pub fn trade_record_size() -> usize {
    TRADE_FIELDS.iter().map(|(_, k)| k.size()).sum()
}

/// The value of one trade-record field, matching its [`Kind`].
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Value of a [`Kind::I32`] field.
    I32(i32),
    /// Value of a [`Kind::I64`] field.
    I64(i64),
    /// Value of a [`Kind::U64`] field.
    U64(u64),
    /// Value of a [`Kind::F64`] field.
    F64(f64),
    /// Value of a [`Kind::Bytes`] field; its length equals the field size.
    Bytes(Vec<u8>),
}

/// A trade record as ordered, typed fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TradeRecord {
    fields: Vec<(&'static str, Value)>,
}

impl TradeRecord {
    /// A zero-initialized record with every field present.
    pub fn zeroed() -> Self {
        let fields = TRADE_FIELDS
            .iter()
            .map(|(name, kind)| {
                let v = match kind {
                    Kind::I32 => Value::I32(0),
                    Kind::I64 => Value::I64(0),
                    Kind::U64 => Value::U64(0),
                    Kind::F64 => Value::F64(0.0),
                    Kind::Bytes(n) => Value::Bytes(vec![0u8; *n]),
                };
                (*name, v)
            })
            .collect();
        TradeRecord { fields }
    }

    /// The value of the field called `name`, or `None` if there is no such
    /// field in [`TRADE_FIELDS`].
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.fields.iter().find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    /// Replace the value of the field called `name`.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a field in [`TRADE_FIELDS`], or if
    /// `value` does not match the field's [`Kind`] (including a byte value whose
    /// length differs from the field size). The record is left unchanged.
    pub fn set(&mut self, name: &'static str, value: Value) -> Result<()> {
        let kind = TRADE_FIELDS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, k)| *k)
            .ok_or_else(|| ProtocolError::new(format!("unknown trade field {name}")))?;
        let ok = matches!(
            (&value, kind),
            (Value::I32(_), Kind::I32)
                | (Value::I64(_), Kind::I64)
                | (Value::U64(_), Kind::U64)
                | (Value::F64(_), Kind::F64)
        ) || matches!((&value, kind), (Value::Bytes(b), Kind::Bytes(n)) if b.len() == n);
        if !ok {
            return Err(ProtocolError::new(format!(
                "type/size mismatch for field {name}"
            )));
        }
        if let Some(slot) = self.fields.iter_mut().find(|(n, _)| *n == name) {
            slot.1 = value;
        }
        Ok(())
    }
}

/// Serialize a record to its 800 fixed bytes.
///
/// # Errors
///
/// Returns an error if the record does not hold exactly the [`TRADE_FIELDS`] in
/// order, or if a value does not match its field's kind or size.
pub fn pack_trade_record(record: &TradeRecord) -> Result<Vec<u8>> {
    if record.fields.len() != TRADE_FIELDS.len() {
        return Err(ProtocolError::new("trade record has the wrong field set"));
    }
    let mut out = Vec::with_capacity(trade_record_size());
    for ((name, kind), (fname, value)) in TRADE_FIELDS.iter().zip(record.fields.iter()) {
        if name != fname {
            return Err(ProtocolError::new("trade record field order differs"));
        }
        match (kind, value) {
            (Kind::I32, Value::I32(v)) => out.extend_from_slice(&v.to_le_bytes()),
            (Kind::I64, Value::I64(v)) => out.extend_from_slice(&v.to_le_bytes()),
            (Kind::U64, Value::U64(v)) => out.extend_from_slice(&v.to_le_bytes()),
            (Kind::F64, Value::F64(v)) => out.extend_from_slice(&v.to_le_bytes()),
            (Kind::Bytes(n), Value::Bytes(b)) if b.len() == *n => out.extend_from_slice(b),
            _ => {
                return Err(ProtocolError::new(format!(
                    "invalid trade record field: {name}"
                )));
            }
        }
    }
    Ok(out)
}

/// Parse the 800 fixed bytes into a typed record.
///
/// # Errors
///
/// Returns an error if `record` is not exactly 800 bytes long.
pub fn parse_trade_record(record: &[u8]) -> Result<TradeRecord> {
    if record.len() != trade_record_size() {
        return Err(ProtocolError::new(format!(
            "trade record must contain exactly {} bytes",
            trade_record_size()
        )));
    }
    let mut fields = Vec::with_capacity(TRADE_FIELDS.len());
    let mut off = 0usize;
    for (name, kind) in TRADE_FIELDS.iter() {
        let sz = kind.size();
        let slice = &record[off..off + sz];
        let value = match kind {
            Kind::I32 => Value::I32(i32::from_le_bytes(slice.try_into().unwrap())),
            Kind::I64 => Value::I64(i64::from_le_bytes(slice.try_into().unwrap())),
            Kind::U64 => Value::U64(u64::from_le_bytes(slice.try_into().unwrap())),
            Kind::F64 => Value::F64(f64::from_le_bytes(slice.try_into().unwrap())),
            Kind::Bytes(_) => Value::Bytes(slice.to_vec()),
        };
        fields.push((*name, value));
        off += sz;
    }
    Ok(TradeRecord { fields })
}

/// Write UTF-16LE into a fixed slice, null-padded or truncated to `dst.len()`.
fn write_utf16_field(dst: &mut [u8], s: &str) {
    let mut off = 0usize;
    for unit in s.encode_utf16() {
        if off + 2 > dst.len() {
            break;
        }
        dst[off..off + 2].copy_from_slice(&unit.to_le_bytes());
        off += 2;
    }
    dst[off..].fill(0);
}

/// UTF-16LE, null-padded (or truncated) to `size` bytes.
///
/// Truncation happens on a 2-byte unit boundary, so a surrogate pair can be cut
/// in half; an odd trailing byte of `size` stays zero.
pub fn utf16_field(s: &str, size: usize) -> Vec<u8> {
    let mut v = vec![0u8; size];
    write_utf16_field(&mut v, s);
    v
}

/// Byte offset of the `login` (u64) field inside the 800-byte trade record.
pub const TRADE_LOGIN_OFFSET: usize = 72;

/// Extract the `login` field from a validated 800-byte trade record without allocating.
///
/// # Errors
///
/// Returns an error if `record` is not exactly 800 bytes long.
pub fn trade_record_login(record: &[u8]) -> Result<u64> {
    if record.len() != 800 {
        return Err(ProtocolError::new(
            "trade record must contain exactly 800 bytes",
        ));
    }
    Ok(u64::from_le_bytes(
        record[TRADE_LOGIN_OFFSET..TRADE_LOGIN_OFFSET + 8]
            .try_into()
            .unwrap(),
    ))
}

/// High-level fields for a market/pending trade request. String fields are
/// UTF-16LE; the symbol occupies the `symbol` field. Unlisted fields are zero.
#[derive(Debug, Clone, Default)]
pub struct MarketTradeFields {
    /// Request identifier (`request_id`).
    pub request_id: i32,
    /// Request action code (`trade_type`); the browser layer uses 1-4 for market
    /// execution, 5 for placing a pending order, 6 and 7 for modifying a
    /// position or an order, and 8 for cancelling an order.
    pub trade_type: i32,
    /// Trading account login (`login`).
    pub login: u64,
    /// Symbol name, written as UTF-16LE in 64 bytes (`symbol`).
    pub symbol: String,
    /// Volume in wire units of 1e-8 lot (`volume_units`).
    pub volume_units: u64,
    /// Number of price digits of the symbol (`digits`).
    pub digits: i32,
    /// Order type code (`order_type`): 0 buy and 1 sell, or 2-7 for the pending
    /// kinds.
    pub order_type: i32,
    /// Fill policy code (`fill_policy`).
    pub fill_policy: i32,
    /// Expiration type code (`expiration_type`).
    pub expiration_type: i32,
    /// Order price (`price`).
    pub price: f64,
    /// Stop-loss price (`stop_loss`).
    pub stop_loss: f64,
    /// Take-profit price (`take_profit`).
    pub take_profit: f64,
    /// Price deviation allowance, written as given (`deviation`).
    pub deviation: u64,
    /// Expert identifier (`expert_id`).
    pub expert_id: i64,
    /// Trade comment, written as UTF-16LE in 64 bytes and truncated to 32 units
    /// (`comment`).
    pub comment: String,
    /// Ticket of the pending order being changed or cancelled (`order_ticket`).
    pub order_ticket: i64,
    /// Ticket of the position being changed or closed (`position_ticket`).
    pub position_ticket: i64,
    /// Ticket of the opposite position for a close-by (`opposite_position_ticket`).
    pub opposite_position_ticket: i64,
    /// Limit price of a stop-limit order (`stop_limit_price`).
    pub stop_limit_price: f64,
    /// Expiration time in seconds on the broker server clock; the browser layer
    /// writes the UTC expiry plus the server clock offset (`expiration_time`).
    pub expiration_time: i64,
    /// Placed-type code (`placed_type`).
    pub placed_type: i32,
}

/// Build the canonical 800-byte trade record from high-level fields.
///
/// # Errors
///
/// Never fails at present; the `Result` is part of the signature so that
/// validation can be added without changing it.
pub fn build_trade_record(f: &MarketTradeFields) -> Result<Vec<u8>> {
    let mut out = vec![0u8; 800];
    out[0..4].copy_from_slice(&f.request_id.to_le_bytes());
    out[68..72].copy_from_slice(&f.trade_type.to_le_bytes());
    out[72..80].copy_from_slice(&f.login.to_le_bytes());
    write_utf16_field(&mut out[288..352], &f.symbol);
    out[352..360].copy_from_slice(&f.volume_units.to_le_bytes());
    out[368..372].copy_from_slice(&f.digits.to_le_bytes());
    out[400..408].copy_from_slice(&f.order_ticket.to_le_bytes());
    out[480..488].copy_from_slice(&f.expiration_time.to_le_bytes());
    out[488..492].copy_from_slice(&f.order_type.to_le_bytes());
    out[492..496].copy_from_slice(&f.fill_policy.to_le_bytes());
    out[496..500].copy_from_slice(&f.expiration_type.to_le_bytes());
    out[508..512].copy_from_slice(&f.placed_type.to_le_bytes());
    out[528..536].copy_from_slice(&f.price.to_le_bytes());
    out[536..544].copy_from_slice(&f.stop_limit_price.to_le_bytes());
    out[544..552].copy_from_slice(&f.stop_loss.to_le_bytes());
    out[552..560].copy_from_slice(&f.take_profit.to_le_bytes());
    out[560..568].copy_from_slice(&f.deviation.to_le_bytes());
    out[600..608].copy_from_slice(&f.expert_id.to_le_bytes());
    write_utf16_field(&mut out[608..672], &f.comment);
    out[672..680].copy_from_slice(&f.position_ticket.to_le_bytes());
    out[680..688].copy_from_slice(&f.opposite_position_ticket.to_le_bytes());
    Ok(out)
}

/// Build the signed trade payload: `0x00` + record + TLV 85 (HMAC-SHA256).
///
/// The TLV is the tag byte `85`, an `i32` length of 32, then the HMAC-SHA256 of
/// the record under `signing_key`, for 838 bytes in total.
///
/// # Errors
///
/// Returns an error if `record` is not exactly 800 bytes long.
pub fn make_signed_trade_payload(record: &[u8], signing_key: &[u8; 32]) -> Result<Vec<u8>> {
    if record.len() != 800 {
        return Err(ProtocolError::new("expected 800-byte record"));
    }
    let mut mac = HmacSha256::new_from_slice(signing_key).expect("hmac key");
    mac.update(record);
    let signature = mac.finalize().into_bytes();
    let mut out = Vec::with_capacity(1 + 800 + 5 + 32);
    out.push(0x00);
    out.extend_from_slice(record);
    out.push(85);
    out.extend_from_slice(&(signature.len() as i32).to_le_bytes());
    out.extend_from_slice(&signature);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tlv::parse_tlvs;

    #[test]
    fn record_size_is_800() {
        assert_eq!(trade_record_size(), 800);
    }

    #[test]
    fn position_and_order_mutations_encode_their_own_ticket_fields() {
        let bytes = build_trade_record(&MarketTradeFields {
            order_ticket: 123,
            position_ticket: 456,
            opposite_position_ticket: 789,
            stop_limit_price: 1.25,
            expiration_time: 1_900_000_000,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(i64::from_le_bytes(bytes[400..408].try_into().unwrap()), 123);
        assert_eq!(i64::from_le_bytes(bytes[672..680].try_into().unwrap()), 456);
        assert_eq!(i64::from_le_bytes(bytes[680..688].try_into().unwrap()), 789);
        assert_eq!(
            f64::from_le_bytes(bytes[536..544].try_into().unwrap()),
            1.25
        );
        assert_eq!(
            i64::from_le_bytes(bytes[480..488].try_into().unwrap()),
            1_900_000_000
        );
    }

    #[test]
    fn zero_record_round_trips_and_signs() {
        let zero = pack_trade_record(&TradeRecord::zeroed()).unwrap();
        assert_eq!(zero.len(), 800);
        let parsed = parse_trade_record(&zero).unwrap();
        assert_eq!(pack_trade_record(&parsed).unwrap(), zero);
        assert!(matches!(parsed.get("text_018"), Some(Value::Bytes(b)) if b.len() == 128));
        assert!(matches!(parsed.get("comment"), Some(Value::Bytes(b)) if b.len() == 64));
    }

    #[test]
    fn set_fields_and_round_trip() {
        let mut r = TradeRecord::zeroed();
        r.set("request_id", Value::I32(42)).unwrap();
        r.set("login", Value::U64(12345678)).unwrap();
        r.set("price", Value::F64(1.125)).unwrap();
        r.set("volume_units", Value::U64(100000000)).unwrap();
        assert!(r.set("price", Value::I32(1)).is_err()); // wrong type
        assert!(r.set("comment", Value::Bytes(vec![0u8; 10])).is_err()); // wrong size
        let encoded = pack_trade_record(&r).unwrap();
        assert_eq!(parse_trade_record(&encoded).unwrap(), r);
    }

    #[test]
    fn signed_payload_shape() {
        let mut r = TradeRecord::zeroed();
        r.set("request_id", Value::I32(42)).unwrap();
        let encoded = pack_trade_record(&r).unwrap();
        let key: [u8; 32] = (0..32u8).collect::<Vec<_>>().try_into().unwrap();
        let payload = make_signed_trade_payload(&encoded, &key).unwrap();
        assert_eq!(payload[0], 0);
        assert_eq!(&payload[1..801], &encoded[..]);
        assert_eq!(parse_tlvs(&payload[801..]).unwrap()[0].0, 85);
        assert_eq!(payload.len(), 838);
    }
}

/// One record of a command-55 subtype-35 trade update: a 152-byte transaction,
/// the 800-byte echoed request, a 260-byte result, and any per-record extension
/// tail preserved within its stride.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeUpdateRecord {
    /// The 152-byte transaction block.
    pub transaction: Vec<u8>,
    /// The 800-byte echoed trade request record.
    pub request: Vec<u8>,
    /// The 260-byte result block.
    pub result: Vec<u8>,
    /// Bytes of the record beyond the 1212-byte base; empty when the stride is
    /// exactly 1212.
    pub tail: Vec<u8>,
}

/// A parsed command-55 subtype-35 trade update body.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeUpdate35 {
    /// Record count declared in the body (always positive).
    pub count: i32,
    /// Size in bytes of each record, at least 1212.
    pub stride: usize,
    /// The records, `count` of them.
    pub records: Vec<TradeUpdateRecord>,
}

/// Parse a command-55 subtype-35 body: `u8 subtype(35) || i32 count`, then
/// `count` fixed records of `stride = (remaining / count)` bytes, each split
/// into `transaction[152] + request[800] + result[260] + tail`. The 1212-byte
/// base excludes the count word.
///
/// # Errors
///
/// Returns an error if the body is shorter than 5 bytes, the subtype is not 35,
/// the count is not positive, the remaining bytes do not divide evenly by the
/// count, or the resulting stride is below 1212 bytes.
pub fn parse_trade_update_35(body: &[u8]) -> Result<TradeUpdate35> {
    if body.len() < 5 {
        return Err(ProtocolError::new(
            "trade update too short for subtype + count",
        ));
    }
    if body[0] != 35 {
        return Err(ProtocolError::new("not a subtype-35 trade update"));
    }
    let count = i32::from_le_bytes([body[1], body[2], body[3], body[4]]);
    if count <= 0 {
        return Err(ProtocolError::new("trade update count must be positive"));
    }
    let remaining = body.len() - 5;
    let count_usize = count as usize;
    if !remaining.is_multiple_of(count_usize) {
        return Err(ProtocolError::new(
            "trade update body not divisible by count",
        ));
    }
    let stride = remaining / count_usize;
    if stride < 1212 {
        return Err(ProtocolError::new(
            "trade update stride below the 1212-byte base",
        ));
    }
    let mut records = Vec::with_capacity(count_usize);
    let mut off = 5;
    for _ in 0..count_usize {
        let rec = &body[off..off + stride];
        records.push(TradeUpdateRecord {
            transaction: rec[0..152].to_vec(),
            request: rec[152..952].to_vec(),
            result: rec[952..1212].to_vec(),
            tail: rec[1212..].to_vec(),
        });
        off += stride;
    }
    Ok(TradeUpdate35 {
        count,
        stride,
        records,
    })
}

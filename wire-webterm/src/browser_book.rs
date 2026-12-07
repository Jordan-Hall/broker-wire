//! Strict decoder for the [`CMD_POSITIONS`](crate::protocol::CMD_POSITIONS) (command 4) login snapshot.
//!
//! Produces exact, JSON-serializable representations of the open positions and
//! pending orders reported in a command-4 body. A later command-4 read is not a
//! live book; use [`crate::browser_live_book::LiveBook`] to mirror ongoing updates.
use crate::browser_reads::fixed_text;
use serde::Serialize;

/// Open position decoded from a command-4 login snapshot or command-10 push update.
#[derive(Debug, Serialize)]
pub struct BookPosition {
    /// Non-zero position ticket formatted as a decimal string to preserve full `u64` precision.
    pub ticket: String,
    /// Client strategy identifier (magic number) formatted as a decimal string.
    pub magic: String,
    /// Non-empty instrument symbol name.
    pub symbol: String,
    /// Position direction (`0` for buy, `1` for sell).
    pub side: u32,
    /// Position volume in integer wire units formatted as a decimal string.
    pub volume_units: String,
    /// Open price.
    pub price: f64,
    /// Stop-loss price (`0.0` when unset).
    pub sl: f64,
    /// Take-profit price (`0.0` when unset).
    pub tp: f64,
    /// Broker-reported floating profit.
    pub profit: f64,
    /// Commission amount.
    pub commission: f64,
    /// Accumulated swap amount.
    pub swap: f64,
    /// Open timestamp in server-clock seconds.
    pub server_time: u32,
    /// Position comment text.
    pub comment: String,
}
/// Order decoded from a command-4 login snapshot or command-10 push update.
#[derive(Debug, Serialize)]
pub struct BookOrder {
    /// Non-zero order ticket formatted as a decimal string to preserve full `u64` precision.
    pub ticket: String,
    /// Client strategy identifier (magic number) formatted as a decimal string.
    pub magic: String,
    /// Non-empty instrument symbol name.
    pub symbol: String,
    /// Wire order type code (`2..=7` for pending orders in a login snapshot; `0..=8` in live updates).
    pub kind: u32,
    /// Order volume in integer wire units formatted as a decimal string.
    pub volume_units: String,
    /// Order price.
    pub price: f64,
    /// Stop-limit trigger price (`0.0` when unused).
    pub stop_limit: f64,
    /// Stop-loss price (`0.0` when unset).
    pub sl: f64,
    /// Take-profit price (`0.0` when unset).
    pub tp: f64,
    /// Order setup timestamp in server-clock seconds.
    pub server_time: u32,
    /// Expiration policy code (`0..=3`).
    pub expiration_type: u32,
    /// Expiration timestamp in server-clock seconds (`0` when not applicable).
    pub server_expiry: u32,
    /// Order comment text.
    pub comment: String,
}
/// Decoded [`CMD_POSITIONS`](crate::protocol::CMD_POSITIONS) login snapshot.
#[derive(Debug, Serialize)]
pub struct LoginBook {
    /// Schema version of the serialized JSON document (currently `1`).
    pub schema_version: u8,
    /// Source tag identifying the snapshot origin (`"login-snapshot"`).
    pub source: &'static str,
    /// Freshness marker (`"not-established"`).
    pub freshness: &'static str,
    /// Open positions decoded from the snapshot.
    pub positions: Vec<BookPosition>,
    /// Pending orders decoded from the snapshot.
    pub orders: Vec<BookOrder>,
}
pub(crate) fn u32_at(raw: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap())
}
pub(crate) fn u64_at(raw: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(raw[offset..offset + 8].try_into().unwrap())
}
pub(crate) fn amount(raw: &[u8], offset: usize) -> Result<f64, String> {
    let number = f64::from_le_bytes(raw[offset..offset + 8].try_into().unwrap());
    if !number.is_finite() {
        return Err("Invalid book amount".into());
    }
    Ok(number)
}
pub(crate) fn ticket(raw: &[u8]) -> Result<String, String> {
    let value = u64_at(raw, 0);
    if value == 0 {
        return Err("Invalid book ticket".into());
    }
    Ok(value.to_string())
}
fn symbol(raw: &[u8]) -> Result<String, String> {
    let value = fixed_text(raw)?;
    if value.is_empty() {
        return Err("Invalid book symbol".into());
    }
    Ok(value)
}
pub(crate) fn position_record(raw: &[u8]) -> Result<BookPosition, String> {
    if raw.len() != crate::parse::pos_size() {
        return Err("Invalid position record length".into());
    }
    let side = u32_at(raw, 88);
    if side > 1 {
        return Err("Invalid position direction".into());
    }
    Ok(BookPosition {
        ticket: ticket(raw)?,
        magic: u64_at(raw, 172).to_string(),
        symbol: symbol(&raw[24..88])?,
        side,
        volume_units: u64_at(raw, 124).to_string(),
        price: amount(raw, 92)?,
        sl: amount(raw, 108)?,
        tp: amount(raw, 116)?,
        profit: amount(raw, 132)?,
        commission: amount(raw, 156)?,
        swap: amount(raw, 164)?,
        server_time: u32_at(raw, 16),
        comment: fixed_text(&raw[188..252])?,
    })
}
pub(crate) fn order_record(raw: &[u8], pending_only: bool) -> Result<BookOrder, String> {
    if raw.len() != crate::protocol::ORDER_REC_SIZE {
        return Err("Invalid order record length".into());
    }
    let kind = u32_at(raw, 148);
    let expiration_type = u32_at(raw, 156);
    if kind > 8 || (pending_only && !(2..=7).contains(&kind)) || expiration_type > 3 {
        return Err("Invalid order kind or expiration".into());
    }
    Ok(BookOrder {
        ticket: ticket(raw)?,
        magic: u64_at(raw, 224).to_string(),
        symbol: symbol(&raw[72..136])?,
        kind,
        volume_units: u64_at(raw, 212).to_string(),
        price: amount(raw, 164)?,
        stop_limit: amount(raw, 172)?,
        sl: amount(raw, 188)?,
        tp: amount(raw, 196)?,
        server_time: u32_at(raw, 136),
        expiration_type,
        server_expiry: u32_at(raw, 140),
        comment: fixed_text(&raw[240..304])?,
    })
}
/// Decodes a [`CMD_POSITIONS`](crate::protocol::CMD_POSITIONS) login snapshot body into a [`LoginBook`].
///
/// # Errors
///
/// Returns an error if `body` is shorter than 8 bytes or larger than 4 MiB, if
/// either record count exceeds 5,000, if records are truncated or followed by
/// trailing bytes, if any ticket is zero or duplicated within positions or
/// within orders, if any symbol or comment fails text validation, if a position
/// side exceeds `1`, if a pending order's `kind` is outside `2..=7` or
/// `expiration_type` exceeds `3`, or if any floating-point amount is non-finite.
pub fn login_book(body: &[u8]) -> Result<LoginBook, String> {
    if body.len() < 8 || body.len() > 4_194_304 {
        return Err("Invalid book frame length".into());
    }
    let positions_count = u32_at(body, 0) as usize;
    if positions_count > 5000 {
        return Err("Too many book positions".into());
    }
    let position_size = crate::parse::pos_size();
    let orders_offset = 4 + positions_count * position_size;
    if orders_offset + 4 > body.len() {
        return Err("Truncated book positions".into());
    }
    let orders_count = u32_at(body, orders_offset) as usize;
    if orders_count > 5000 {
        return Err("Too many book orders".into());
    }
    if orders_offset + 4 + orders_count * crate::protocol::ORDER_REC_SIZE != body.len() {
        return Err("Truncated or trailing book records".into());
    }
    let mut positions = Vec::with_capacity(positions_count);
    let mut orders = Vec::with_capacity(orders_count);
    let mut tickets = std::collections::HashSet::new();
    for raw in body[4..orders_offset].chunks_exact(position_size) {
        let ticket = ticket(raw)?;
        if !tickets.insert(ticket.clone()) {
            return Err("Duplicate position ticket".into());
        }
        positions.push(position_record(raw)?);
    }
    tickets.clear();
    for raw in body[orders_offset + 4..]
        .as_chunks::<{ crate::protocol::ORDER_REC_SIZE }>()
        .0
    {
        let ticket = ticket(raw)?;
        if !tickets.insert(ticket.clone()) {
            return Err("Duplicate order ticket".into());
        }
        orders.push(order_record(raw, true)?);
    }
    Ok(LoginBook {
        schema_version: 1,
        source: "login-snapshot",
        freshness: "not-established",
        positions,
        orders,
    })
}
/// Decodes a [`CMD_POSITIONS`](crate::protocol::CMD_POSITIONS) login snapshot with [`login_book`] and serializes it as compact JSON.
///
/// # Errors
///
/// Returns an error if [`login_book`] rejects `body` or if JSON serialization fails.
pub fn login_book_json(body: &[u8]) -> Result<String, String> {
    serde_json::to_string(&login_book(body)?).map_err(|_| "Book read encoding failed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn body() -> Vec<u8> {
        let mut raw = vec![0; crate::parse::pos_size()];
        raw[0..8].copy_from_slice(&u64::MAX.to_le_bytes());
        raw[24..26].copy_from_slice(&('X' as u16).to_le_bytes());
        raw[124..132].copy_from_slice(&u64::MAX.to_le_bytes());
        let mut body = 1u32.to_le_bytes().to_vec();
        body.extend(raw);
        body.extend(0u32.to_le_bytes());
        body
    }
    #[test]
    fn preserves_exact_ticket_volume_and_login_snapshot_semantics() {
        let book = login_book(&body()).unwrap();
        assert_eq!(book.positions[0].ticket, u64::MAX.to_string());
        assert_eq!(book.positions[0].volume_units, u64::MAX.to_string());
        assert_eq!(book.source, "login-snapshot");
        assert_eq!(book.freshness, "not-established");
        assert!(login_book(&[0; 8]).unwrap().positions.is_empty());
    }
    #[test]
    fn pending_order_fields_are_exact_and_duplicate_records_are_refused() {
        let mut raw = vec![0; crate::protocol::ORDER_REC_SIZE];
        raw[0..8].copy_from_slice(&u64::MAX.to_le_bytes());
        raw[72..74].copy_from_slice(&('X' as u16).to_le_bytes());
        raw[148..152].copy_from_slice(&6u32.to_le_bytes());
        raw[156..160].copy_from_slice(&2u32.to_le_bytes());
        raw[164..172].copy_from_slice(&123.5f64.to_le_bytes());
        raw[172..180].copy_from_slice(&123f64.to_le_bytes());
        raw[212..220].copy_from_slice(&u64::MAX.to_le_bytes());
        raw[224..232].copy_from_slice(&u64::MAX.to_le_bytes());
        let mut body = 0u32.to_le_bytes().to_vec();
        body.extend(1u32.to_le_bytes());
        body.extend(&raw);
        let order = login_book(&body).unwrap().orders.remove(0);
        assert_eq!(
            (order.ticket, order.magic, order.volume_units),
            (
                u64::MAX.to_string(),
                u64::MAX.to_string(),
                u64::MAX.to_string()
            )
        );
        assert_eq!(
            (
                order.kind,
                order.expiration_type,
                order.price,
                order.stop_limit
            ),
            (6, 2, 123.5, 123.)
        );
        body[4..8].copy_from_slice(&2u32.to_le_bytes());
        body.extend(&raw);
        assert!(login_book(&body).unwrap_err().contains("Duplicate"));
    }
    #[test]
    fn invalid_counts_partial_records_and_nonfinite_amounts_refuse_the_whole_book() {
        let body = body();
        for length in [0, 4, 8, body.len() - 1] {
            assert!(login_book(&body[..length]).is_err());
        }
        let mut oversized = vec![0; 8];
        oversized[..4].copy_from_slice(&5001u32.to_le_bytes());
        assert!(login_book(&oversized).is_err());
        let mut trailing = body.clone();
        trailing.push(0);
        assert!(login_book(&trailing).is_err());
        let mut invalid = body;
        invalid[4 + 92..4 + 100].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(login_book_json(&invalid).is_err());
    }
}

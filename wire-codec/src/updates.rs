//! Broker-pushed account, order and position changes (command 55).
use crate::{
    account::{AccountState, parse_account_update_19},
    error::{ProtocolError, Result},
    reader::Reader,
    records::{Deal, Order, Record, Symbol},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// What happened to a record in a pushed transaction.
pub enum Change {
    /// The record was added.
    Add,
    /// The record was modified.
    Update,
    /// The record was removed.
    Delete,
}

fn transaction(r: &mut Reader<'_>) -> Result<Change> {
    let bytes = r.take(152)?;
    match i32::from_le_bytes(bytes[4..8].try_into().unwrap()) {
        0 => Ok(Change::Add),
        1 => Ok(Change::Update),
        2 => Ok(Change::Delete),
        other => Err(ProtocolError::new(format!(
            "unknown transaction action {other}"
        ))),
    }
}

#[derive(Debug, Clone)]
/// A decoded command-55 push.
pub enum Update {
    /// Symbol definitions (kind 7).
    Symbols(Vec<Symbol>),
    /// Account state records (kind 19).
    Account(Vec<AccountState>),
    /// Order changes (kind 31), each with its change type.
    Orders(Vec<(Change, Order)>),
    /// Position changes (kind 33).
    Positions(Vec<PositionChange>),
    /// Any other kind; its body is not decoded.
    Other,
}

#[derive(Debug, Clone)]
/// One position transaction from a kind-33 update.
pub struct PositionChange {
    /// Whether the position was added, updated or deleted.
    pub change: Change,
    /// The deal (execution) record of the transaction.
    pub deal: Deal,
    /// The resulting position record (the second record of the transaction).
    pub position: Deal,
    /// `(balance, credit)` read from the attached account record, present only
    /// for an [`Change::Add`] with a non-zero deal ticket. A present
    /// `(0.0, 0.0)` is a real value.
    pub balance: Option<(f64, f64)>,
    /// Additional deal records attached to the transaction (for example a
    /// close-by execution).
    pub related_deals: Vec<Deal>,
    /// Additional position records attached to the transaction.
    pub related_positions: Vec<Deal>,
}

/// Decode a command-55 push body with no record-count budget.
///
/// The first byte selects the kind: 7 symbols, 19 account, 31 orders, 33
/// positions; any other kind decodes to [`Update::Other`] without inspecting
/// the rest.
///
/// # Errors
///
/// Returns an error if the data is truncated, a count is invalid, a transaction
/// action is unknown, a record fails to parse, or bytes trail the last record.
pub fn decode_update(bytes: &[u8]) -> Result<Update> {
    decode_update_bounded(bytes, usize::MAX)
}
fn count(r: &mut Reader<'_>, stride: usize, budget: &mut usize) -> Result<usize> {
    let count = r.count(stride)?;
    *budget = budget
        .checked_sub(count)
        .ok_or_else(|| ProtocolError::new("native update record limit exceeded"))?;
    Ok(count)
}
pub(crate) fn decode_update_bounded(bytes: &[u8], mut budget: usize) -> Result<Update> {
    let strict = budget != usize::MAX;
    let mut r = Reader::new(bytes);
    let kind = r.byte()?;
    let result = match kind {
        7 => {
            let mut symbols = Vec::new();
            for _ in 0..count(&mut r, 3348, &mut budget)? {
                r.take(32)?;
                let info = r.take(1952)?;
                let group = r.take(1228)?;
                symbols.push(Symbol::parse(info, group)?);
                for _ in 0..14 {
                    let count = count(&mut r, 40, &mut budget)?;
                    r.take(count * 40)?;
                }
                r.take(80)?;
            }
            Update::Symbols(symbols)
        }
        19 => {
            // Fixed subtype-19 records have a 216-byte prefix and 2996-byte account.
            let records = count(&mut r, 216 + crate::account::ACCOUNT_REC_SIZE, &mut budget)?;
            if strict && r.remaining.len() != records * (216 + crate::account::ACCOUNT_REC_SIZE) {
                return Err(ProtocolError::new("trailing native account update bytes"));
            }
            return Ok(Update::Account(parse_account_update_19(bytes)?));
        }
        31 => {
            let mut orders = Vec::new();
            for _ in 0..count(&mut r, 788, &mut budget)? {
                let action = transaction(&mut r)?;
                orders.push((action, Order::parse(r.take(636)?)?));
            }
            Update::Orders(orders)
        }
        33 => {
            let mut positions = Vec::new();
            for _ in 0..count(&mut r, 1760, &mut budget)? {
                let action = transaction(&mut r)?;
                let deal = Deal::parse(r.take(672)?)?;
                let position = Deal::parse(r.take(672)?)?;
                let account = Record::new(r.take(192)?, 192)?;
                let balance = if action == Change::Add && deal.ticket != 0 {
                    Some((account.f64(8), account.f64(16)))
                } else {
                    None
                };
                r.take(64)?;
                let mut related_deals = Vec::new();
                for _ in 0..count(&mut r, 672, &mut budget)? {
                    related_deals.push(Deal::parse(r.take(672)?)?);
                }
                let mut related_positions = Vec::new();
                for _ in 0..count(&mut r, 672, &mut budget)? {
                    related_positions.push(Deal::parse(r.take(672)?)?);
                }
                positions.push(PositionChange {
                    change: action,
                    deal,
                    position,
                    balance,
                    related_deals,
                    related_positions,
                });
            }
            Update::Positions(positions)
        }
        _ => return Ok(Update::Other),
    };
    if !r.remaining.is_empty() {
        return Err(ProtocolError::new("trailing trade update bytes"));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_updates_reject_count_before_allocating_and_account_suffixes() {
        let mut orders = vec![0; 5 + 2 * 788];
        orders[0] = 31;
        orders[1..5].copy_from_slice(&2i32.to_le_bytes());
        assert!(decode_update_bounded(&orders, 1).is_err());
        assert!(decode_update_bounded(&orders, 2).is_ok());
        let account = vec![19, 0, 0, 0, 0, 0];
        assert!(decode_update_bounded(&account, 5000).is_err());
        assert!(decode_update(&account).is_ok());
    }
    #[test]
    fn position_state_is_the_second_record_and_zero_balance_is_real() {
        let mut bytes = vec![0; 1765];
        bytes[0] = 33;
        bytes[1..5].copy_from_slice(&1i32.to_le_bytes());
        bytes[157..165].copy_from_slice(&100u64.to_le_bytes());
        bytes[829..837].copy_from_slice(&200u64.to_le_bytes());
        bytes[1117..1125].copy_from_slice(&200u64.to_le_bytes());
        bytes[1053..1061].copy_from_slice(&1_000_000u64.to_le_bytes());
        let Update::Positions(changes) = decode_update(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(changes[0].deal.ticket, 100);
        assert_eq!(changes[0].position.ticket, 200);
        assert_eq!(changes[0].position.volume, 1_000_000);
        assert_eq!(changes[0].balance, Some((0.0, 0.0)));
        bytes[9..13].copy_from_slice(&1i32.to_le_bytes());
        let Update::Positions(changes) = decode_update(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(changes[0].balance, None);
        bytes.pop();
        assert!(decode_update(&bytes).is_err());
    }
    #[test]
    fn close_by_keeps_execution_and_position_arrays_separate() {
        let mut bytes = vec![0; 1765];
        bytes[0] = 33;
        bytes[1..5].copy_from_slice(&1i32.to_le_bytes());
        bytes.truncate(1757);
        bytes.extend(1i32.to_le_bytes());
        let mut deal = [0; 672];
        deal[..8].copy_from_slice(&101u64.to_le_bytes());
        deal[288..296].copy_from_slice(&202u64.to_le_bytes());
        bytes.extend(deal);
        bytes.extend(1i32.to_le_bytes());
        let mut position = [0; 672];
        position[..8].copy_from_slice(&202u64.to_le_bytes());
        bytes.extend(position);
        let Update::Positions(changes) = decode_update(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(changes[0].related_deals[0].ticket, 101);
        assert_eq!(changes[0].related_positions[0].ticket, 202);
        assert_eq!(changes[0].related_positions[0].volume, 0);
        bytes.pop();
        assert!(decode_update(&bytes).is_err());
    }
}

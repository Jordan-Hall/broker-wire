//! Strict decoder for [`CMD_TRADE_UPDATES`](crate::protocol::CMD_TRADE_UPDATES) (command 10) push packets.
//!
//! Decoding validates the entire packet before returning any observations.
use crate::browser_book::{self, BookOrder, BookPosition};
use serde::Serialize;

const MAX_FRAME: usize = 4_194_304;
const MAX_RECORDS: usize = 5000;

/// Single state change decoded from a [`CMD_TRADE_UPDATES`](crate::protocol::CMD_TRADE_UPDATES) push packet.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum BookObservation {
    /// An order was added or updated.
    Order {
        /// Decoded order record (allows order kinds `0..=8`).
        order: BookOrder,
    },
    /// An order was removed from the book.
    OrderRemoved {
        /// Decimal ticket string of the removed order.
        ticket: String,
    },
    /// A position was opened or updated with non-zero volume.
    Position {
        /// Decoded position record.
        position: BookPosition,
    },
    /// A position was closed (its volume reached zero).
    PositionRemoved {
        /// Decimal ticket string of the closed position.
        ticket: String,
    },
    /// Account balance and credit reported alongside a deal update.
    Balance {
        /// Account balance.
        balance: f64,
        /// Account credit.
        credit: f64,
    },
}

struct Cursor<'a> {
    body: &'a [u8],
    offset: usize,
}
impl<'a> Cursor<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], String> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or("Book update length overflow")?;
        let value = self
            .body
            .get(self.offset..end)
            .ok_or("Truncated book update")?;
        self.offset = end;
        Ok(value)
    }
    fn count(&mut self) -> Result<usize, String> {
        let count = browser_book::u32_at(self.take(4)?, 0) as usize;
        if count > MAX_RECORDS {
            return Err("Too many book update records".into());
        }
        Ok(count)
    }
}
fn position(raw: &[u8], allow_absent: bool) -> Result<Option<BookObservation>, String> {
    if allow_absent && browser_book::u64_at(raw, 0) == 0 {
        return Ok(None);
    }
    let ticket = browser_book::ticket(raw)?;
    Ok(Some(if browser_book::u64_at(raw, 124) == 0 {
        BookObservation::PositionRemoved { ticket }
    } else {
        BookObservation::Position {
            position: browser_book::position_record(raw)?,
        }
    }))
}

/// Decodes a complete [`CMD_TRADE_UPDATES`](crate::protocol::CMD_TRADE_UPDATES) push body into an ordered list of [`BookObservation`] items.
///
/// # Errors
///
/// Returns an error if `body` is empty or larger than 4 MiB, if any record is
/// truncated, if an update kind is neither `0` nor `2` or an action exceeds
/// `2`, if the total record count exceeds 5,000, if any account amount in a
/// deal update is non-finite, or if any embedded order or position record fails
/// validation.
pub fn decode(body: &[u8]) -> Result<Vec<BookObservation>, String> {
    if body.is_empty() || body.len() > MAX_FRAME {
        return Err("Invalid book update frame length".into());
    }
    let mut cursor = Cursor { body, offset: 0 };
    let mut observations = Vec::new();
    let mut records = 0usize;
    while cursor.offset < body.len() {
        let header = cursor.take(12)?;
        let kind = browser_book::u32_at(header, 0);
        let action = browser_book::u32_at(header, 8);
        if action > 2 {
            return Err("Unsupported book update action".into());
        }
        records += 1;
        if records > MAX_RECORDS {
            return Err("Too many book update records".into());
        }
        match kind {
            0 => {
                let raw = cursor.take(crate::protocol::ORDER_REC_SIZE)?;
                observations.push(if action == 2 {
                    BookObservation::OrderRemoved {
                        ticket: browser_book::ticket(raw)?,
                    }
                } else {
                    BookObservation::Order {
                        order: browser_book::order_record(raw, false)?,
                    }
                });
            }
            2 => {
                cursor.take(crate::parse::DEAL_REC_SIZE)?;
                let primary = cursor.take(crate::parse::pos_size())?;
                let account = cursor.take(40)?;
                // Even values outside the emitted balance observation must be finite.
                for offset in (0..40).step_by(8) {
                    browser_book::amount(account, offset)?;
                }
                if action == 0 {
                    observations.push(BookObservation::Balance {
                        balance: browser_book::amount(account, 0)?,
                        credit: browser_book::amount(account, 8)?,
                    });
                }
                if let Some(value) = position(primary, true)? {
                    observations.push(value);
                }
                let deals = cursor.count()?;
                records = records
                    .checked_add(deals)
                    .ok_or("Book update count overflow")?;
                if records > MAX_RECORDS {
                    return Err("Too many book update records".into());
                }
                cursor.take(deals * crate::parse::DEAL_REC_SIZE)?;
                let positions = cursor.count()?;
                records = records
                    .checked_add(positions)
                    .ok_or("Book update count overflow")?;
                if records > MAX_RECORDS {
                    return Err("Too many book update records".into());
                }
                for _ in 0..positions {
                    let raw = cursor.take(crate::parse::pos_size())?;
                    if let Some(value) = position(raw, false)? {
                        observations.push(value);
                    }
                }
            }
            _ => return Err("Unsupported book update kind".into()),
        }
    }
    Ok(observations)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn removal(ticket: u64) -> Vec<u8> {
        let mut body = vec![0; 12 + crate::protocol::ORDER_REC_SIZE];
        body[8..12].copy_from_slice(&2u32.to_le_bytes());
        body[12..20].copy_from_slice(&ticket.to_le_bytes());
        body
    }
    #[test]
    fn exact_removal_ticket_does_not_require_deleted_symbol_fields() {
        match &decode(&removal(u64::MAX)).unwrap()[..] {
            [BookObservation::OrderRemoved { ticket }] => assert_eq!(ticket, &u64::MAX.to_string()),
            other => panic!("Unexpected observations: {other:?}"),
        }
        assert!(decode(&removal(0)).is_err());
    }
    #[test]
    fn live_market_orders_preserve_exact_units_without_becoming_pending_orders() {
        let mut body = removal(u64::MAX);
        body[8..12].fill(0);
        let raw = &mut body[12..];
        raw[72..74].copy_from_slice(&('X' as u16).to_le_bytes());
        raw[212..220].copy_from_slice(&u64::MAX.to_le_bytes());
        match &decode(&body).unwrap()[..] {
            [BookObservation::Order { order }] => {
                assert_eq!(order.kind, 0);
                assert_eq!(order.volume_units, u64::MAX.to_string());
            }
            other => panic!("Unexpected observations: {other:?}"),
        }
        assert!(browser_book::order_record(&body[12..], true).is_err());
        body[12 + 148..12 + 152].copy_from_slice(&8u32.to_le_bytes());
        match &decode(&body).unwrap()[..] {
            [BookObservation::Order { order }] => assert_eq!(order.kind, 8),
            other => panic!("Unexpected observations: {other:?}"),
        }
        assert!(browser_book::order_record(&body[12..], true).is_err());
        body[12 + 148..12 + 152].copy_from_slice(&9u32.to_le_bytes());
        assert!(decode(&body).is_err());
    }
    #[test]
    fn malformed_suffix_never_returns_a_partial_update() {
        let mut body = removal(7);
        body.extend([0; 11]);
        assert!(decode(&body).is_err());
        let mut unknown = removal(7);
        unknown[0..4].copy_from_slice(&1u32.to_le_bytes());
        assert!(decode(&unknown).is_err());
        unknown[0..4].fill(0);
        unknown[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert!(decode(&unknown).is_err());
    }
    #[test]
    fn closed_position_and_counted_tail_are_validated() {
        let mut body =
            vec![0; 12 + crate::parse::DEAL_REC_SIZE + crate::parse::pos_size() + 40 + 8];
        body[0..4].copy_from_slice(&2u32.to_le_bytes());
        let primary = 12 + crate::parse::DEAL_REC_SIZE;
        body[primary..primary + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        match &decode(&body).unwrap()[..] {
            [
                BookObservation::Balance { .. },
                BookObservation::PositionRemoved { ticket },
            ] => assert_eq!(ticket, &u64::MAX.to_string()),
            other => panic!("Unexpected observations: {other:?}"),
        }
        body.pop();
        assert!(decode(&body).is_err());
        body.push(0);
        let account = primary + crate::parse::pos_size();
        body[account..account + 8].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(decode(&body).is_err());
    }
}

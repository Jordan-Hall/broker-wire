//! Owned login-seed and [`CMD_TRADE_UPDATES`](crate::protocol::CMD_TRADE_UPDATES) (command 10) book mirror.
//!
//! Buffers pre-seed push updates until the initial [`CMD_POSITIONS`](crate::protocol::CMD_POSITIONS)
//! login snapshot arrives, then replays them in order. Its presence does not grant execution authority.
use crate::browser_book::{BookOrder, BookPosition};
use crate::browser_updates::{self, BookObservation};
use serde::Serialize;
use std::collections::BTreeMap;

const MAX_BOOK: usize = 5000;
const MAX_QUEUED: usize = 5000;
const MAX_QUEUED_BYTES: usize = 4_194_304;

#[derive(Debug, Default)]
struct State {
    seeded: bool,
    positions: BTreeMap<String, BookPosition>,
    orders: BTreeMap<String, BookOrder>,
    balance: Option<(f64, f64)>,
    queued: Vec<BookObservation>,
    queued_bytes: usize,
}
impl State {
    fn apply(&mut self, observation: BookObservation) -> Result<(), String> {
        match observation {
            BookObservation::Order { order } => {
                self.orders.insert(order.ticket.clone(), order);
            }
            BookObservation::OrderRemoved { ticket } => {
                self.orders.remove(&ticket);
            }
            BookObservation::Position { position } => {
                self.positions.insert(position.ticket.clone(), position);
            }
            BookObservation::PositionRemoved { ticket } => {
                self.positions.remove(&ticket);
            }
            BookObservation::Balance { balance, credit } => {
                self.balance = Some((balance, credit));
            }
        }
        if self.orders.len() > MAX_BOOK || self.positions.len() > MAX_BOOK {
            return Err("Live book capacity exceeded".into());
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum View<'a> {
    AwaitingSeed {
        schema_version: u8,
        queued_observations: usize,
    },
    Seeded {
        schema_version: u8,
        source: &'static str,
        completeness: &'static str,
        freshness: &'static str,
        positions: Vec<&'a BookPosition>,
        orders: Vec<&'a BookOrder>,
        observed_balance: Option<Balance>,
    },
}
#[derive(Serialize)]
struct Balance {
    balance: f64,
    credit: f64,
}

/// Stateful mirror of positions, orders, and observed balance built from one
/// command-4 login seed and subsequent command-10 push packets.
///
/// Any failure in [`Self::push`] or [`Self::seed`] permanently closes the
/// mirror so callers can never observe a partially updated book.
#[derive(Debug)]
pub struct LiveBook {
    state: Option<State>,
}
impl Default for LiveBook {
    fn default() -> Self {
        Self {
            state: Some(State::default()),
        }
    }
}
impl LiveBook {
    /// Permanently closes the mirror and drops all buffered and mirrored state.
    pub fn close(&mut self) {
        self.state = None;
    }

    // Moving the owned state out makes any failure discard the entire mirror.
    // A partial update can therefore never be observed after an error.
    /// Decodes and applies a [`CMD_TRADE_UPDATES`](crate::protocol::CMD_TRADE_UPDATES) push packet,
    /// or queues its observations if [`Self::seed`] has not yet been called.
    ///
    /// On error, the mirror is permanently closed.
    ///
    /// # Errors
    ///
    /// Returns an error if the mirror is closed, if [`crate::browser_updates::decode`]
    /// fails, if the pre-seed queue exceeds 5,000 observations or 4 MiB of raw
    /// packet bytes, or if the seeded position or order count exceeds 5,000.
    pub fn push(&mut self, body: &[u8]) -> Result<(), String> {
        let mut state = self.state.take().ok_or("Live book is closed")?;
        let observations = browser_updates::decode(body)?;
        if state.seeded {
            for value in observations {
                state.apply(value)?;
            }
        } else {
            state.queued_bytes = state
                .queued_bytes
                .checked_add(body.len())
                .ok_or("Queued book length overflow")?;
            if state.queued_bytes > MAX_QUEUED_BYTES
                || observations.len() > MAX_QUEUED.saturating_sub(state.queued.len())
            {
                return Err("Queued book capacity exceeded".into());
            }
            state.queued.extend(observations);
        }
        self.state = Some(state);
        Ok(())
    }
    /// Seeds the mirror once from a [`CMD_POSITIONS`](crate::protocol::CMD_POSITIONS) login snapshot
    /// and replays any pre-seed queued observations in arrival order.
    ///
    /// On error, the mirror is permanently closed.
    ///
    /// # Errors
    ///
    /// Returns an error if the mirror is closed, if it was already seeded, if
    /// [`crate::browser_book::login_book`] rejects `body`, or if replaying
    /// queued observations causes positions or orders to exceed 5,000 entries.
    pub fn seed(&mut self, body: &[u8]) -> Result<(), String> {
        let mut state = self.state.take().ok_or("Live book is closed")?;
        if state.seeded {
            return Err("Login book was already seeded".into());
        }
        let seed = crate::browser_book::login_book(body)?;
        state.positions = seed
            .positions
            .into_iter()
            .map(|value| (value.ticket.clone(), value))
            .collect();
        state.orders = seed
            .orders
            .into_iter()
            .map(|value| (value.ticket.clone(), value))
            .collect();
        for value in std::mem::take(&mut state.queued) {
            state.apply(value)?;
        }
        state.queued_bytes = 0;
        state.seeded = true;
        self.state = Some(state);
        Ok(())
    }
    /// Serializes the current mirror view as compact JSON (`state: "awaiting-seed"`
    /// before seeding, or `state: "seeded"` afterwards).
    ///
    /// # Errors
    ///
    /// Returns an error if the mirror is closed or if JSON serialization fails.
    pub fn json(&self) -> Result<String, String> {
        let state = self.state.as_ref().ok_or("Live book is closed")?;
        let view = if state.seeded {
            View::Seeded {
                schema_version: 1,
                source: "login-seed-and-pushes",
                completeness: "unknown",
                freshness: "not-established",
                positions: state.positions.values().collect(),
                orders: state.orders.values().collect(),
                observed_balance: state
                    .balance
                    .map(|(balance, credit)| Balance { balance, credit }),
            }
        } else {
            View::AwaitingSeed {
                schema_version: 1,
                queued_observations: state.queued.len(),
            }
        };
        serde_json::to_string(&view).map_err(|_| "Live book encoding failed".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn seed() -> Vec<u8> {
        let mut body = 0u32.to_le_bytes().to_vec();
        body.extend(1u32.to_le_bytes());
        let mut order = vec![0; crate::protocol::ORDER_REC_SIZE];
        order[0..8].copy_from_slice(&u64::MAX.to_le_bytes());
        order[72..74].copy_from_slice(&('X' as u16).to_le_bytes());
        order[148..152].copy_from_slice(&2u32.to_le_bytes());
        body.extend(order);
        body
    }
    fn removal() -> Vec<u8> {
        let mut body = vec![0; 12 + crate::protocol::ORDER_REC_SIZE];
        body[8..12].copy_from_slice(&2u32.to_le_bytes());
        body[12..20].copy_from_slice(&u64::MAX.to_le_bytes());
        body
    }
    #[test]
    fn push_before_seed_does_not_resurrect_removed_orders() {
        let mut book = LiveBook::default();
        book.push(&removal()).unwrap();
        let before: serde_json::Value = serde_json::from_str(&book.json().unwrap()).unwrap();
        assert_eq!(before["state"], "awaiting-seed");
        assert!(before.get("orders").is_none());
        book.seed(&seed()).unwrap();
        let after: serde_json::Value = serde_json::from_str(&book.json().unwrap()).unwrap();
        assert_eq!(after["orders"], serde_json::json!([]));
        assert_eq!(after["completeness"], "unknown");
        assert_eq!(after["freshness"], "not-established");
        assert!(book.seed(&seed()).is_err());
        assert!(book.json().is_err());
    }
    #[test]
    fn malformed_push_discards_mirror_instead_of_publishing_partial_book() {
        let mut book = LiveBook::default();
        book.seed(&seed()).unwrap();
        let mut update = removal();
        update.push(0);
        assert!(book.push(&update).is_err());
        assert!(book.json().is_err());
        assert!(book.push(&removal()).is_err());
    }
    #[test]
    fn queued_observation_limit_closes_before_seed() {
        let mut book = LiveBook::default();
        let frame = removal();
        let mut packet = Vec::new();
        for _ in 0..MAX_QUEUED {
            packet.extend_from_slice(&frame);
        }
        book.push(&packet).unwrap();
        assert!(book.push(&frame).is_err());
        assert!(book.json().is_err());
    }
}

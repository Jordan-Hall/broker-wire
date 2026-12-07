//! Owned observed book, separate from the immutable synchronization baseline.
use crate::{
    error::{ProtocolError, Result},
    records::{Deal, Order, Symbol},
    sync::SynchronizedState,
    updates::{Change, Update},
};
use std::collections::BTreeMap;

const MAX_RECORDS: usize = 5000;
fn error(message: &str) -> ProtocolError {
    ProtocolError::new(message)
}
fn name(value: &str) -> Result<()> {
    if value.is_empty() || value.encode_utf16().count() > 32 || value.chars().any(char::is_control)
    {
        return Err(error("Invalid native observed-book symbol"));
    }
    Ok(())
}
fn order_valid(value: &Order) -> Result<()> {
    if value.ticket == 0 || !(0..=8).contains(&value.kind) {
        return Err(error("Invalid native observed order identity or kind"));
    }
    name(&value.symbol)?;
    crate::read_snapshot::order_projection(value)?;
    Ok(())
}
fn position_valid(value: &Deal) -> Result<()> {
    if value.ticket == 0 || value.position == 0 || !(0..=1).contains(&value.kind) {
        return Err(error(
            "Invalid native observed position identity or direction",
        ));
    }
    name(&value.symbol)?;
    crate::read_snapshot::position_projection(value)?;
    Ok(())
}
#[derive(Debug, Default)]
struct State {
    symbols: BTreeMap<i32, Symbol>,
    symbol_names: BTreeMap<String, i32>,
    orders: BTreeMap<u64, Order>,
    positions: BTreeMap<u64, Deal>,
    balance: Option<(f64, f64)>,
}
impl State {
    fn symbol(&mut self, value: Symbol) -> Result<()> {
        name(&value.name)?;
        crate::read_snapshot::symbol_projection(&value)?;
        if self
            .symbol_names
            .get(&value.name)
            .is_some_and(|id| *id != value.id)
        {
            return Err(error("Ambiguous native observed symbol name"));
        }
        if let Some(previous) = self.symbols.get(&value.id) {
            self.symbol_names.remove(&previous.name);
        }
        self.symbol_names.insert(value.name.clone(), value.id);
        self.symbols.insert(value.id, value);
        self.limit()
    }
    fn order(&mut self, change: Change, value: Order) -> Result<()> {
        if value.ticket == 0 {
            return Err(error("Invalid native observed order ticket"));
        }
        if change == Change::Delete {
            self.orders.remove(&value.ticket);
        } else {
            order_valid(&value)?;
            self.orders.insert(value.ticket, value);
        }
        self.limit()
    }
    fn position(&mut self, value: Deal) -> Result<()> {
        // The existing native session treats a zero identity as no current position.
        if value.ticket == 0 {
            if value.volume == 0 || value.position == 0 {
                return Ok(());
            }
            return Err(error("Invalid native observed position ticket"));
        }
        if value.volume == 0 || value.position == 0 {
            self.positions.remove(&value.ticket);
        } else {
            position_valid(&value)?;
            self.positions.insert(value.ticket, value);
        }
        self.limit()
    }
    fn limit(&self) -> Result<()> {
        if self.symbols.len() > MAX_RECORDS
            || self.orders.len() > MAX_RECORDS
            || self.positions.len() > MAX_RECORDS
        {
            return Err(error("Native observed-book capacity exceeded"));
        }
        Ok(())
    }
}
/// Owned book of symbols, orders and positions, seeded from a
/// [`SynchronizedState`] and then updated from pushed command-55 payloads.
///
/// The seed is copied, so the original state is never modified. Completeness
/// and freshness are not claimed: the JSON view reports both as unknown. A
/// failed [`Self::push`] closes the book permanently.
#[derive(Debug)]
pub struct NativeLiveBook {
    state: Option<State>,
}
impl NativeLiveBook {
    /// Build a book from a synchronized baseline.
    ///
    /// # Errors
    ///
    /// Returns an error if any of symbols, orders or positions exceeds 5,000,
    /// a seed id or ticket is duplicated, or a record has an invalid identity,
    /// kind, symbol name or unrepresentable projection.
    pub fn from_sync(seed: &SynchronizedState) -> Result<Self> {
        if seed.symbols.len() > MAX_RECORDS
            || seed.orders.len() > MAX_RECORDS
            || seed.positions.len() > MAX_RECORDS
        {
            return Err(error("Native observed-book seed capacity exceeded"));
        }
        let mut state = State::default();
        for value in &seed.symbols {
            if state.symbols.contains_key(&value.id) {
                return Err(error("Duplicate native seed symbol id"));
            }
            state.symbol(value.clone())?;
        }
        for value in &seed.orders {
            if state.orders.contains_key(&value.ticket) {
                return Err(error("Duplicate native seed order ticket"));
            }
            state.order(Change::Add, value.clone())?;
        }
        for value in &seed.positions {
            if state.positions.contains_key(&value.ticket) {
                return Err(error("Duplicate native seed position ticket"));
            }
            position_valid(value)?;
            state.positions.insert(value.ticket, value.clone());
        }
        Ok(Self { state: Some(state) })
    }
    /// Close the book, discarding its contents; later pushes and views fail.
    pub fn close(&mut self) {
        self.state = None;
    }
    /// A symbol of the current book by name (for building a trade record).
    pub(crate) fn symbol_named(&self, name: &str) -> Option<Symbol> {
        let state = self.state.as_ref()?;
        state
            .symbol_names
            .get(name)
            .and_then(|id| state.symbols.get(id))
            .cloned()
    }
    pub(crate) fn position(&self, ticket: u64) -> Option<Deal> {
        self.state.as_ref()?.positions.get(&ticket).cloned()
    }
    pub(crate) fn order(&self, ticket: u64) -> Option<Order> {
        self.state.as_ref()?.orders.get(&ticket).cloned()
    }
    pub(crate) fn symbols(&self) -> Result<Vec<Symbol>> {
        let state = self
            .state
            .as_ref()
            .ok_or_else(|| error("Native observed book is closed"))?;
        Ok(state.symbols.values().cloned().collect())
    }
    /// Apply one pushed command-55 payload (see [`crate::updates`]).
    ///
    /// Symbol, order and position changes are merged by id/ticket (orders
    /// deleted on [`Change::Delete`]; positions removed when volume or position
    /// id is zero), and a non-zero position-change balance is recorded as the
    /// observed `(balance, credit)`. Account and other updates are ignored.
    ///
    /// # Errors
    ///
    /// Returns an error if the book is closed, the payload exceeds 4 MiB or
    /// fails to decode, a record is invalid, a balance is not finite, or a
    /// record limit (5,000 each) is exceeded. On any error the book is left
    /// closed.
    pub fn push(&mut self, payload: &[u8]) -> Result<()> {
        let mut state = self
            .state
            .take()
            .ok_or_else(|| error("Native observed book is closed"))?;
        if payload.len() > 4_194_304 {
            return Err(error("Native observed update exceeds packet bound"));
        }
        let update = crate::updates::decode_update_bounded(payload, MAX_RECORDS)?;
        match update {
            Update::Symbols(values) => {
                for value in values {
                    state.symbol(value)?;
                }
            }
            Update::Orders(values) => {
                for (change, value) in values {
                    state.order(change, value)?;
                }
            }
            Update::Positions(values) => {
                for change in values {
                    state.position(change.position)?;
                    for value in change.related_positions {
                        state.position(value)?;
                    }
                    if let Some((balance, credit)) = change.balance {
                        if !balance.is_finite() || !credit.is_finite() {
                            return Err(error("Nonfinite native observed balance"));
                        }
                        state.balance = Some((balance, credit));
                    }
                }
            }
            // Current account restrictions are already owned by NativeReadSession.
            Update::Account(_) | Update::Other => {}
        }
        self.state = Some(state);
        Ok(())
    }
    /// Serialise the book as a JSON string (schema version 1).
    ///
    /// The document lists `symbols`, `orders` and `positions`, an
    /// `observed_balance` object (`balance`, `credit`) or null, and marks
    /// `completeness` as `unknown` and `live_freshness` as `not_established`.
    ///
    /// # Errors
    ///
    /// Returns an error if the book is closed or a record cannot be projected.
    pub fn json(&self) -> Result<String> {
        let state = self
            .state
            .as_ref()
            .ok_or_else(|| error("Native observed book is closed"))?;
        let symbols = state
            .symbols
            .values()
            .map(crate::read_snapshot::symbol_projection)
            .collect::<Result<Vec<_>>>()?;
        let orders = state
            .orders
            .values()
            .map(crate::read_snapshot::order_projection)
            .collect::<Result<Vec<_>>>()?;
        let positions = state
            .positions
            .values()
            .map(crate::read_snapshot::position_projection)
            .collect::<Result<Vec<_>>>()?;
        let balance = state
            .balance
            .map(|(balance, credit)| serde_json::json!({"balance":balance,"credit":credit}));
        serde_json::to_string(&serde_json::json!({"schema_version":1,"source":"native_sync_and_pushes","completeness":"unknown","live_freshness":"not_established","symbols":symbols,"orders":orders,"positions":positions,"observed_balance":balance}))
            .map_err(|_| error("Native observed book could not serialize"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn seed() -> SynchronizedState {
        let mut order = vec![0; 636];
        order[0..8].copy_from_slice(&u64::MAX.to_le_bytes());
        order[88..90].copy_from_slice(&('X' as u16).to_le_bytes());
        order[184..188].copy_from_slice(&2i32.to_le_bytes());
        order[260..268].copy_from_slice(&u64::MAX.to_le_bytes());
        order[272..280].copy_from_slice(&i64::MIN.to_le_bytes());
        SynchronizedState {
            sections: Default::default(),
            account: crate::account::AccountState {
                login: u64::MAX,
                balance: 0.0,
                credit: 0.0,
                blocked: 0.0,
                leverage: 100,
                trade_flags: 0,
            },
            terms: None,
            symbols: vec![],
            orders: vec![Order::parse(&order).unwrap()],
            positions: vec![],
            server_timezone_minutes: None,
            access_points: vec![],
        }
    }
    fn order_removal() -> Vec<u8> {
        let mut bytes = vec![0; 793];
        bytes[0] = 31;
        bytes[1..5].copy_from_slice(&1i32.to_le_bytes());
        bytes[9..13].copy_from_slice(&2i32.to_le_bytes());
        bytes[157..165].copy_from_slice(&u64::MAX.to_le_bytes());
        bytes
    }
    #[test]
    fn observations_preserve_exact_units_and_removals_without_changing_seed() {
        let original = seed();
        let mut book = NativeLiveBook::from_sync(&original).unwrap();
        let before: serde_json::Value = serde_json::from_str(&book.json().unwrap()).unwrap();
        assert_eq!(before["orders"][0]["ticket"], u64::MAX.to_string());
        assert_eq!(before["orders"][0]["volume_units"], u64::MAX.to_string());
        assert_eq!(before["orders"][0]["magic"], i64::MIN.to_string());
        book.push(&order_removal()).unwrap();
        let after: serde_json::Value = serde_json::from_str(&book.json().unwrap()).unwrap();
        assert_eq!(after["orders"], serde_json::json!([]));
        assert_eq!(after["completeness"], "unknown");
        assert_eq!(after["live_freshness"], "not_established");
        assert_eq!(original.orders.len(), 1);
    }
    #[test]
    fn malformed_suffix_irreversibly_closes_the_owned_book() {
        let mut book = NativeLiveBook::from_sync(&seed()).unwrap();
        let mut bytes = order_removal();
        bytes.push(0);
        assert!(book.push(&bytes).is_err());
        assert!(book.json().is_err());
        assert!(book.push(&order_removal()).is_err());
    }
    #[test]
    fn duplicate_seed_or_nonfinite_upsert_is_refused() {
        let mut duplicate = seed();
        duplicate.orders.push(duplicate.orders[0].clone());
        assert!(NativeLiveBook::from_sync(&duplicate).is_err());
        let mut bytes = order_removal();
        bytes[9..13].fill(0);
        bytes[157 + 88..157 + 90].copy_from_slice(&('X' as u16).to_le_bytes());
        bytes[157 + 212..157 + 220].copy_from_slice(&f64::NAN.to_le_bytes());
        let mut book = NativeLiveBook::from_sync(&seed()).unwrap();
        assert!(book.push(&bytes).is_err());
        assert!(book.json().is_err());
    }
    #[test]
    fn related_position_closes_are_not_confused_with_related_execution_deals() {
        let mut original = seed();
        let mut raw = vec![0; 672];
        raw[..8].copy_from_slice(&u64::MAX.to_le_bytes());
        raw[288..296].copy_from_slice(&u64::MAX.to_le_bytes());
        raw[120..122].copy_from_slice(&('X' as u16).to_le_bytes());
        raw[224..232].copy_from_slice(&100u64.to_le_bytes());
        original.positions.push(Deal::parse(&raw).unwrap());
        let mut book = NativeLiveBook::from_sync(&original).unwrap();
        let mut bytes = vec![0; 1757];
        bytes[0] = 33;
        bytes[1..5].copy_from_slice(&1i32.to_le_bytes());
        bytes.extend(1i32.to_le_bytes());
        bytes.extend(raw.clone());
        bytes.extend(1i32.to_le_bytes());
        raw[224..232].fill(0);
        bytes.extend(raw);
        book.push(&bytes).unwrap();
        let after: serde_json::Value = serde_json::from_str(&book.json().unwrap()).unwrap();
        assert_eq!(after["positions"], serde_json::json!([]));
    }
}

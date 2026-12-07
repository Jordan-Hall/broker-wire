//! Persistent broker session with request correlation and authoritative updates.
use crate::{LoginProfile, Session, endpoints::EndpointPool};
use broker_wire_codec::{
    depth::{DepthRecord, decode_depth},
    error::{ProtocolError, Result},
    quotes::decode_quotes,
    reassembly::Message,
    records::{Symbol, TradeResult},
    subscription::make_depth_subscription_payload,
    sync::SynchronizedState,
    updates::{Change, Update, decode_update},
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

mod history;
mod pending;
pub use history::{BarRequest, DealRequest, TickDay, TickStep, TickWalk, token_day};
pub use pending::{MAX_TRADES_IN_FLIGHT, Request, TRADE_RESULT_DEADLINE, TradePending};
mod margin;

/// A keepalive goes out this often, whatever else is sent, and the broker
/// answers it. Other requests used to count as one: a run of subscriptions
/// held the keepalive back and the broker reset the session.
const KEEPALIVE: Duration = Duration::from_secs(10);
/// With keepalives answered, a live connection is never silent this long: on
/// a closed market the answers were at most 20 s apart. A connection whose
/// peer vanished without closing it (no FIN, no RST) would otherwise poll
/// empty forever while quotes silently stop.
pub const RECEIVE_DEADLINE: Duration = Duration::from_secs(45);

/// Connection and authentication parameters for [`Client::connect`] and
/// [`Client::connect_with_endpoints`].
///
/// Its `Debug` output omits `login` and `password`.
#[derive(Clone)]
pub struct Config {
    /// Comma-separated `host:port` or `[IPv6]:port` bootstrap addresses.
    pub address: String,
    /// Broker account login identifier.
    pub login: u64,
    /// Account password used during authentication.
    pub password: String,
    /// Client build number presented during handshake; must match `profile`.
    pub client_build: u16,
    /// Validated login profile supplying expected identity and metadata.
    pub profile: LoginProfile,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("address", &self.address)
            .field("client_build", &self.client_build)
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

/// Combined bid/ask quote snapshot for one symbol.
#[derive(Debug, Clone, PartialEq)]
pub struct Quote {
    /// Broker symbol name.
    pub symbol: String,
    /// Conservative timestamp in broker-clock milliseconds (`bid_time_ms.min(ask_time_ms)`).
    pub time_ms: i64,
    /// Latest observed bid price.
    pub bid: f64,
    /// Latest observed ask price.
    pub ask: f64,
    /// Timestamp of the latest bid observation in broker-clock milliseconds.
    pub bid_time_ms: i64,
    /// Timestamp of the latest ask observation in broker-clock milliseconds.
    pub ask_time_ms: i64,
}

#[derive(Clone, Copy)]
struct QuoteSide {
    price: f64,
    time_ms: i64,
}
#[derive(Default)]
struct QuoteObservation {
    bid: Option<QuoteSide>,
    ask: Option<QuoteSide>,
}

/// Outcome of a submitted trade request.
#[derive(Debug, Clone)]
pub enum TradeOutcome {
    /// Broker returned a final [`TradeResult`] (acceptance or rejection).
    Confirmed(TradeResult),
    /// Transmission failed, the connection dropped, or the result deadline
    /// elapsed before a final confirmation arrived; reconcile against account state.
    Uncertain(String),
}

/// High-level stateful broker client maintaining synchronized account state,
/// live quotes, depth updates, history queries, and trade correlation.
///
/// Its `Debug` output reports only connection health, account mode, and
/// collection counts.
pub struct Client {
    session: Session,
    /// Synchronized account, terms, symbol catalog, working orders, positions,
    /// and routing state, kept up to date as broker pushes arrive.
    pub state: SynchronizedState,
    /// Latest complete bid/ask quotes keyed by symbol name.
    pub quotes: BTreeMap<String, Quote>,
    quote_observations: BTreeMap<String, QuoteObservation>,
    /// Account mode validated from the [`LoginProfile`] (`"demo"`, `"contest"`, or `"real"`).
    pub account_mode: Option<String>,
    subscriptions: BTreeSet<i32>,
    symbol_ids: HashMap<i32, usize>,
    symbol_names: HashMap<String, usize>,
    changed_quotes: Vec<Quote>,
    depth_subscriptions: BTreeSet<u32>,
    changed_depth: Vec<DepthRecord>,
    last_ping: Instant,
    last_receive: Instant,
    receive_deadline: Duration,
    healthy: bool,
    account_server: String,
    requests: pending::Requests,
    /// Trades awaiting their final result, by request ID.
    trade_pending: BTreeMap<i32, pending::TradePending>,
    /// Every trade request ID sent or resumed on this session: never reused.
    used_trade_ids: BTreeSet<i32>,
    trade_results: BTreeMap<i32, TradeOutcome>,
    changed_trade_results: Vec<(i32, TradeOutcome)>,
    deal_cache: history::DealCache,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("healthy", &self.healthy)
            .field("account_mode", &self.account_mode)
            .field("symbols", &self.state.symbols.len())
            .field("quotes", &self.quotes.len())
            .field("trades_in_flight", &self.trade_pending.len())
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Validate `config` against its profile, create an [`EndpointPool`] from
    /// `config.address`, and connect, authenticate, and synchronize.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if profile validation, address parsing,
    /// dialing, authentication, or synchronization fails.
    pub fn connect(config: &Config) -> Result<Self> {
        // Check enrollment before parsing/dialing another account's addresses.
        config.profile.account_mode(config.login)?;
        config.profile.validate_client_build(config.client_build)?;
        Self::connect_with_endpoints(config, &mut EndpointPool::new(&config.address)?)
    }

    /// Connect, authenticate, and synchronize using a caller-owned
    /// [`EndpointPool`], learning newly advertised access points and pinning
    /// the authenticated peer.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if profile validation, dialing,
    /// authentication, or synchronization fails.
    pub fn connect_with_endpoints(config: &Config, endpoints: &mut EndpointPool) -> Result<Self> {
        let account_mode = Some(config.profile.account_mode(config.login)?.to_string());
        config.profile.validate_client_build(config.client_build)?;
        let mut session = endpoints.connect()?;
        session.authenticate(config.login, &config.password, config.client_build)?;
        let state = session.synchronize(&config.profile)?.state;
        endpoints.learn(&state.access_points);
        endpoints.authenticated(session.peer_addr()?);
        let symbol_ids: HashMap<i32, usize> = state
            .symbols
            .iter()
            .enumerate()
            .map(|(index, s)| (s.id, index))
            .collect();
        let symbol_names: HashMap<String, usize> = state
            .symbols
            .iter()
            .enumerate()
            .map(|(index, s)| (s.name.clone(), index))
            .collect();
        let live_since = state_time(&state);
        Ok(Self {
            session,
            state,
            quotes: BTreeMap::new(),
            quote_observations: BTreeMap::new(),
            account_mode,
            subscriptions: BTreeSet::new(),
            symbol_ids,
            symbol_names,
            changed_quotes: Vec::new(),
            depth_subscriptions: BTreeSet::new(),
            changed_depth: Vec::new(),
            last_ping: Instant::now(),
            last_receive: Instant::now(),
            receive_deadline: RECEIVE_DEADLINE,
            healthy: true,
            account_server: config.profile.server().to_string(),
            requests: Default::default(),
            trade_pending: BTreeMap::new(),
            used_trade_ids: BTreeSet::new(),
            trade_results: BTreeMap::new(),
            changed_trade_results: Vec::new(),
            deal_cache: history::DealCache::new(live_since),
        })
    }

    /// Look up a symbol in the synchronized catalog by exact `name`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if `name` is not present in the catalog.
    pub fn symbol(&self, name: &str) -> Result<&Symbol> {
        self.symbol_names
            .get(name)
            .and_then(|&index| self.state.symbols.get(index))
            .ok_or_else(|| ProtocolError::new(format!("unknown symbol {name}")))
    }

    /// Return the remote socket address of the active broker connection.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if querying the socket peer address fails.
    pub fn peer_addr(&self) -> Result<std::net::SocketAddr> {
        self.session.peer_addr()
    }

    /// Subscribe to live quotes for `names` as well as any currency-conversion
    /// symbols needed to convert profit or margin into the account currency.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if any symbol is unknown or sending the
    /// subscription request fails.
    pub fn subscribe(&mut self, names: &[String]) -> Result<()> {
        let mut ids: Vec<_> = names
            .iter()
            .map(|name| self.symbol(name).map(|s| s.id))
            .collect::<Result<_>>()?;
        if let Some(terms) = &self.state.terms {
            for name in names {
                let symbol = self.symbol(name)?;
                for currency in [&symbol.profit_currency, &symbol.margin_currency] {
                    if let Some(path) = self.conversion_path(currency, &terms.currency, false) {
                        ids.extend(path.into_iter().map(|(s, _)| s.id));
                    }
                }
            }
        }
        self.subscriptions.extend(ids);
        self.session
            .subscribe(&self.subscriptions.iter().copied().collect::<Vec<_>>())?;
        Ok(())
    }

    /// Subscribe to broker depth deltas. An empty response is not fabricated liquidity.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if any symbol is unknown, has a negative ID,
    /// or sending the depth subscription request fails.
    pub fn subscribe_depth(&mut self, names: &[String]) -> Result<()> {
        let ids: Vec<u32> = names
            .iter()
            .map(|n| {
                self.symbol(n).and_then(|s| {
                    s.id.try_into()
                        .map_err(|_| ProtocolError::new("negative depth symbol ID"))
                })
            })
            .collect::<Result<_>>()?;
        self.depth_subscriptions.extend(ids);
        self.session.send_request(
            106,
            &make_depth_subscription_payload(
                &self.depth_subscriptions.iter().copied().collect::<Vec<_>>(),
            ),
        )?;
        Ok(())
    }

    /// Preserve ordered wire deltas until their broker-specific book rules are verified.
    pub fn take_depth_updates(&mut self) -> Vec<DepthRecord> {
        std::mem::take(&mut self.changed_depth)
    }

    /// Drain and return all quote updates accumulated since the previous call.
    pub fn take_quotes(&mut self) -> Vec<Quote> {
        std::mem::take(&mut self.changed_quotes)
    }

    fn conversion_path<'a>(
        &'a self,
        from: &'a str,
        to: &str,
        quoted: bool,
    ) -> Option<Vec<(&'a Symbol, bool)>> {
        if from == to {
            return Some(Vec::new());
        }
        let mut queue = std::collections::VecDeque::from([(from, Vec::new())]);
        let mut visited: HashSet<&str> = HashSet::from([from]);
        while let Some((currency, path)) = queue.pop_front() {
            if currency == to {
                return Some(path);
            }
            if path.len() >= 3 {
                continue;
            }
            for s in &self.state.symbols {
                if quoted
                    && !self
                        .quotes
                        .get(&s.name)
                        .is_some_and(|q| q.bid > 0.0 && q.ask > 0.0)
                {
                    continue;
                }
                let (next, forward) = if s.base_currency == currency {
                    (s.profit_currency.as_str(), true)
                } else if s.profit_currency == currency {
                    (s.base_currency.as_str(), false)
                } else {
                    continue;
                };
                if next.is_empty() || !visited.insert(next) {
                    continue;
                }
                let mut next_path = path.clone();
                next_path.push((s, forward));
                queue.push_back((next, next_path));
            }
        }
        None
    }

    /// Compute a currency conversion rate from `from` to `to` across up to
    /// three quoted symbols, choosing ask or bid per leg according to `loss`.
    ///
    /// Returns `Some(1.0)` when `from == to`, or `None` when no fully quoted
    /// path exists.
    pub fn conversion_rate(&self, from: &str, to: &str, loss: bool) -> Option<f64> {
        let mut rate = 1.0;
        for (s, forward) in self.conversion_path(from, to, true)? {
            let q = self.quotes.get(&s.name)?;
            rate *= if forward {
                if loss { q.ask } else { q.bid }
            } else {
                1.0 / if loss { q.bid } else { q.ask }
            };
        }
        Some(rate)
    }

    /// How long since the broker last sent anything.
    pub fn quiet_for(&self) -> Duration {
        self.last_receive.elapsed()
    }

    /// Asks the broker for a sign of life and waits up to `within` for any
    /// message. False when none came: the connection is presumed dead and
    /// needs a fresh one, as after any failed poll.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if sending the keepalive ping or polling fails.
    pub fn probe(&mut self, within: Duration) -> Result<bool> {
        self.session.send_request(10, &[])?;
        self.last_ping = Instant::now();
        let deadline = Instant::now() + within;
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            if self
                .poll(remaining.min(Duration::from_millis(100)))?
                .is_some()
            {
                return Ok(true);
            }
        }
        self.healthy = false;
        self.quotes.clear();
        self.quote_observations.clear();
        self.changed_quotes.clear();
        Ok(false)
    }

    /// Send due keepalives, wait up to `timeout` for the next message, and
    /// apply any quote, depth, account, order, position, symbol, or
    /// trade-result update.
    ///
    /// On error, marks the client unhealthy and clears cached quotes so the
    /// caller must reconnect.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if the client is already unhealthy, if the
    /// broker stays silent past the receive deadline, or on transport,
    /// decoding, validation, or consumer-queue bound failures.
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<Message>> {
        if !self.healthy {
            return Err(ProtocolError::new(
                "native state requires a fresh synchronization",
            ));
        }
        let result = self.poll_inner(timeout);
        if result.is_err() {
            self.healthy = false;
            self.quotes.clear();
            self.quote_observations.clear();
            self.changed_quotes.clear();
        }
        result
    }

    fn poll_inner(&mut self, timeout: Duration) -> Result<Option<Message>> {
        if self.last_ping.elapsed() >= KEEPALIVE {
            self.session.send_request(10, &[])?;
            self.last_ping = Instant::now();
        }
        let message = self.session.poll_message(timeout)?;
        match &message {
            Some(m) => {
                self.last_receive = Instant::now();
                self.requests.accept(m);
                self.apply(m)?;
            }
            None if self.last_receive.elapsed() >= self.receive_deadline => {
                return Err(ProtocolError::new(format!(
                    "broker sent nothing for {} s",
                    self.receive_deadline.as_secs()
                )));
            }
            None => (),
        }
        Ok(message)
    }

    /// How long the connection may stay silent before it is presumed dead.
    /// Defaults to [`RECEIVE_DEADLINE`]; shorter only makes sense in tests.
    pub fn set_receive_deadline(&mut self, deadline: Duration) {
        self.receive_deadline = deadline;
    }

    fn apply(&mut self, m: &Message) -> Result<()> {
        match m.command {
            50 | 51 => {
                for row in decode_quotes(&m.payload, m.command)? {
                    let id: i32 = row
                        .symbol_id
                        .try_into()
                        .map_err(|_| ProtocolError::new("quote symbol ID overflow"))?;
                    let index = *self
                        .symbol_ids
                        .get(&id)
                        .ok_or_else(|| ProtocolError::new("quote for unknown symbol ID"))?;
                    let s = &self.state.symbols[index];
                    if !(0..=12).contains(&s.digits) {
                        return Err(ProtocolError::new("invalid native quote precision"));
                    }
                    let scale = 10f64.powi(s.digits);
                    let (bid, ask, component) = if m.command == 50 {
                        (
                            row.live_get("bid_integer"),
                            row.live_get("ask_integer"),
                            row.live_get("millisecond_component"),
                        )
                    } else {
                        (row.field_get(0), row.field_get(3), row.field_get(26))
                    };
                    for value in [bid, ask].into_iter().flatten() {
                        if value <= 0 || value > 9_007_199_254_740_991 {
                            return Err(ProtocolError::new(
                                "native quote price is nonpositive or outside exact numeric precision",
                            ));
                        }
                    }
                    let time_ms = (row.seconds * 1000 + component.unwrap_or(0))
                        .try_into()
                        .map_err(|_| ProtocolError::new("quote timestamp overflow"))?;
                    let observed = if let Some(existing) = self.quote_observations.get_mut(&s.name)
                    {
                        existing
                    } else {
                        self.quote_observations.entry(s.name.clone()).or_default()
                    };
                    if let Some(v) = bid {
                        observed.bid = Some(QuoteSide {
                            price: v as f64 / scale,
                            time_ms,
                        });
                    }
                    if let Some(v) = ask {
                        observed.ask = Some(QuoteSide {
                            price: v as f64 / scale,
                            time_ms,
                        });
                    }
                    if let (Some(bid), Some(ask)) = (observed.bid, observed.ask) {
                        if bid.price > ask.price {
                            return Err(ProtocolError::new("native quote spread is crossed"));
                        }
                        let quote = Quote {
                            symbol: s.name.clone(),
                            time_ms: bid.time_ms.min(ask.time_ms),
                            bid: bid.price,
                            ask: ask.price,
                            bid_time_ms: bid.time_ms,
                            ask_time_ms: ask.time_ms,
                        };
                        if self.changed_quotes.len() >= 100_000 {
                            return Err(ProtocolError::new("quote consumer fell behind"));
                        }
                        self.quotes.insert(s.name.clone(), quote.clone());
                        self.changed_quotes.push(quote);
                    }
                }
            }
            52 => {
                let records = decode_depth(&m.payload)?;
                if self.changed_depth.len() + records.len() > 10_000 {
                    return Err(ProtocolError::new("depth consumer fell behind"));
                }
                for record in records {
                    if !self.symbol_ids.contains_key(&record.symbol_id) {
                        return Err(ProtocolError::new("unknown depth symbol ID"));
                    }
                    self.changed_depth.push(record);
                }
            }
            55 if m.payload.first() == Some(&35) => {
                for result in TradeResult::decode_update(&m.payload)? {
                    self.apply_trade_result(result);
                }
            }
            55 => match decode_update(&m.payload)? {
                Update::Symbols(symbols) => {
                    for symbol in symbols {
                        if let Some(&index) = self.symbol_ids.get(&symbol.id) {
                            let previous = &self.state.symbols[index];
                            let name_changed = previous.name != symbol.name;
                            if name_changed || previous.digits != symbol.digits {
                                self.quotes.remove(&previous.name);
                                self.quote_observations.remove(&previous.name);
                                self.changed_quotes
                                    .retain(|quote| quote.symbol != previous.name);
                            }
                            if name_changed {
                                self.symbol_names.remove(&previous.name);
                                self.symbol_names.insert(symbol.name.clone(), index);
                            }
                            self.state.symbols[index] = symbol;
                        } else {
                            let index = self.state.symbols.len();
                            self.symbol_ids.insert(symbol.id, index);
                            self.symbol_names.insert(symbol.name.clone(), index);
                            self.state.symbols.push(symbol);
                        }
                    }
                }
                Update::Account(accounts) => {
                    for account in accounts {
                        if account.login == self.state.account.login {
                            self.state.account = account;
                        }
                    }
                }
                Update::Orders(orders) => {
                    for (change, order) in orders {
                        self.state.orders.retain(|o| o.ticket != order.ticket);
                        if change != Change::Delete {
                            self.state.orders.push(order);
                        }
                    }
                }
                Update::Positions(changes) => {
                    for change in changes {
                        self.deal_cache.push(change.change, change.deal);
                        for deal in change.related_deals {
                            self.deal_cache.push(change.change, deal);
                        }
                        for position in
                            std::iter::once(change.position).chain(change.related_positions)
                        {
                            self.state.positions.retain(|p| p.ticket != position.ticket);
                            if position.volume > 0 && position.position != 0 {
                                self.state.positions.push(position);
                            }
                        }
                        if let Some((balance, credit)) = change.balance {
                            self.state.account.balance = balance;
                            self.state.account.credit = credit;
                        }
                    }
                    let names: Vec<_> = self
                        .state
                        .positions
                        .iter()
                        .filter_map(|p| {
                            self.symbol(&p.symbol)
                                .ok()
                                .filter(|s| !self.subscriptions.contains(&s.id))
                                .map(|s| s.name.clone())
                        })
                        .collect();
                    if !names.is_empty() {
                        self.subscribe(&names)?;
                    }
                }
                Update::Other => (),
            },
            _ => (),
        }
        Ok(())
    }

    fn request(&mut self, command: u8, payload: &[u8]) -> Result<Message> {
        let request = self.begin_request(command, payload)?;
        loop {
            if let Some(message) = self.finish_request(request)? {
                return Ok(message);
            }
            self.poll(Duration::from_millis(20))?;
        }
    }

    /// Once transmission starts, any failure is uncertain. The client never
    /// retries a trade. Request IDs correlate results; they do not deduplicate.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] only when pre-transmission checks in
    /// [`Client::begin_trade`] reject `record` before writing to the socket;
    /// post-transmission failures return `Ok(TradeOutcome::Uncertain(_))`.
    pub fn trade(&mut self, record: &[u8]) -> Result<TradeOutcome> {
        self.trade_with(record, false)
    }

    /// Submit an entry and wait for its final result. A provisional ticket is
    /// retained for correlation but does not release the active dealer request.
    ///
    /// # Errors
    ///
    /// Same as [`Client::trade`].
    pub fn place(&mut self, record: &[u8]) -> Result<TradeOutcome> {
        self.trade_with(record, true)
    }

    fn trade_with(&mut self, record: &[u8], _early: bool) -> Result<TradeOutcome> {
        let request = self.begin_trade(record)?;
        loop {
            if let Some(outcome) = self.finish_trade(request) {
                return Ok(outcome);
            }
            if let Err(error) = self.poll(Duration::from_millis(20)) {
                return Ok(TradeOutcome::Uncertain(error.to_string()));
            }
        }
    }
}

fn state_time(state: &SynchronizedState) -> Option<i64> {
    let offset = i64::from(state.server_timezone_minutes?) * 60;
    let utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(utc as i64 + offset)
}

#[cfg(test)]
mod tests;

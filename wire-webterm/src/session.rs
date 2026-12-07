//! A long-running account session on top of [`Client`]: the part every host
//! application needs and should not have to learn the hard way.
//!
//! * A stalled quote stream is resubscribed and, if necessary, redialled.
//!   Healthy sessions retain their pushed account book and connection.
//! * A refused login backs off (5 s up to 5 min) instead of retrying every few
//!   seconds, which a broker sees as abuse.
//! * A quote that has not filled yet is never reported as zero.
//! * Equity is balance plus floating profit: the account frame reports equity
//!   as the balance.
//! * Mutation ids retain their broker receipts, including results arriving
//!   after a caller timeout. Unresolved mutations prevent another send.
//! * A connection whose socket has closed is dialled again on the next call,
//!   and tick streams follow the new connection.
//! * Times are UTC. The server sends candles, deals and positions on its own
//!   clock; the account frame says how far that runs ahead of UTC.
//! * Symbols in use carry their full specification, and their tick value in
//!   the account currency is derived from contract size, tick size and the
//!   quote of a converting currency pair.
//!
//! Everything here uses this crate's own types, so a host maps them into its
//! own model at its edge.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::stream::{self, Stream};
use tokio::sync::Mutex;

use crate::protocol::{
    FILL_FOK, FILL_RETURN, TRADE_CANCEL, TRADE_MARKET, TRADE_MODIFY, TRADE_MODIFY_ORDER,
    TRADE_PENDING, TYPE_BUY, TYPE_SELL, pack_op, set_op_expiration,
};
use crate::search::DirectoryConfig;
use crate::{Account, Candle, Client, Deal, Order, Position, Quote, Symbol};

/// Seconds to wait after the nth consecutive failed dial.
const RECONNECT_BACKOFF: &[u64] = &[5, 15, 30, 60, 120, 300];
/// A healthy socket can stop streaming quotes while position updates continue.
/// Silent this long, subscriptions are re-sent; silent for `QUOTE_REDIAL`,
/// the session redials (at most once per `REDIAL_EVERY` so a closed market
/// cannot trigger rapid login loops).
const QUOTE_RESUBSCRIBE: Duration = Duration::from_secs(60);
const QUOTE_REDIAL: Duration = Duration::from_secs(180);
const REDIAL_EVERY: Duration = Duration::from_secs(15 * 60);
#[derive(Debug, PartialEq, Eq)]
enum QuietAction {
    None,
    Resubscribe,
    Redial,
}

#[derive(Default)]
struct QuoteWatchdog {
    resubscribed_at: Option<Instant>,
    redialled_at: Option<Instant>,
}

impl QuoteWatchdog {
    fn observe(&mut self, silence: Duration, now: Instant) -> QuietAction {
        if silence < QUOTE_RESUBSCRIBE {
            return QuietAction::None;
        }
        if silence >= QUOTE_REDIAL
            && self
                .redialled_at
                .is_none_or(|t| now.duration_since(t) >= REDIAL_EVERY)
        {
            self.redialled_at = Some(now);
            QuietAction::Redial
        } else if self
            .resubscribed_at
            .is_none_or(|t| now.duration_since(t) >= QUOTE_RESUBSCRIBE)
        {
            self.resubscribed_at = Some(now);
            QuietAction::Resubscribe
        } else {
            QuietAction::None
        }
    }
}

/// Longest comment the web terminal accepts on an order.
const MAX_COMMENT_CHARS: usize = 26;

/// Error returned by [`Session`] operations.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionError {
    /// Cannot reach or log in to the server right now; try again later.
    Unavailable(String),
    /// The server refused the trade request.
    Rejected {
        /// The server's result code for the refused request.
        retcode: u32,
        /// A description of the refusal.
        message: String,
    },
    /// Any other failure, with a human-readable description.
    Other(String),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Unavailable(m) | SessionError::Other(m) => f.write_str(m),
            SessionError::Rejected { retcode, message } => {
                write!(f, "rejected ({retcode}): {message}")
            }
        }
    }
}

impl std::error::Error for SessionError {}

fn other(e: impl std::fmt::Display) -> SessionError {
    SessionError::Other(e.to_string())
}

/// Trade direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Buy (long).
    Buy,
    /// Sell (short).
    Sell,
}

impl Side {
    /// From the protocol's position/deal side code (0 buy, 1 sell).
    pub fn from_code(code: u32) -> Self {
        if code == 1 { Side::Sell } else { Side::Buy }
    }
}

/// The kind of a pending order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderKind {
    /// Buy when the price falls to the order price.
    BuyLimit,
    /// Sell when the price rises to the order price.
    SellLimit,
    /// Buy when the price rises to the order price.
    BuyStop,
    /// Sell when the price falls to the order price.
    SellStop,
    /// Buy stop that places a buy limit at the stop-limit price once triggered.
    BuyStopLimit,
    /// Sell stop that places a sell limit at the stop-limit price once triggered.
    SellStopLimit,
}

impl OrderKind {
    /// From the protocol's order type code (2 buy limit through 7 sell
    /// stop-limit); any other code maps to [`OrderKind::BuyLimit`].
    pub fn from_code(code: u32) -> Self {
        match code {
            3 => OrderKind::SellLimit,
            4 => OrderKind::BuyStop,
            5 => OrderKind::SellStop,
            6 => OrderKind::BuyStopLimit,
            7 => OrderKind::SellStopLimit,
            _ => OrderKind::BuyLimit,
        }
    }

    fn code(self) -> u32 {
        match self {
            OrderKind::BuyLimit => 2,
            OrderKind::SellLimit => 3,
            OrderKind::BuyStop => 4,
            OrderKind::SellStop => 5,
            OrderKind::BuyStopLimit => 6,
            OrderKind::SellStopLimit => 7,
        }
    }
}

/// What the account holds right now.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Balance from the server; `equity` is recomputed as balance + floating.
    pub account: Account,
    /// Opening times are UTC.
    pub positions: Vec<Position>,
    /// Pending orders. Setup and expiry times are UTC.
    pub orders: Vec<Order>,
    /// Quotes for every symbol with an open position or order and every
    /// symbol a host has asked for. A symbol whose book has not filled yet is
    /// absent, never zero. Times are UTC.
    pub quotes: HashMap<String, Quote>,
    /// The symbol list. Symbols a host trades or has asked for carry their
    /// full specification (`Symbol::full`).
    pub symbols: HashMap<String, Symbol>,
    /// Money per tick per lot in the account currency, for fully specified
    /// symbols whose profit currency converts to it. A symbol whose rate is
    /// unknown is absent rather than guessed.
    pub tick_values: HashMap<String, f64>,
    /// Local clock when the snapshot was built, in milliseconds since the Unix
    /// epoch.
    pub timestamp_ms: i64,
    /// True when this call redialled the session first.
    pub refreshed: bool,
}

/// A trade request.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Open a position at the market price.
    Market {
        /// Symbol name.
        symbol: String,
        /// Direction.
        side: Side,
        /// Volume in lots.
        volume: f64,
        /// Stop-loss price, `0.0` for none.
        sl: f64,
        /// Take-profit price, `0.0` for none.
        tp: f64,
        /// Order comment; cut to 26 characters, keeping a trailing `#tag`.
        comment: String,
    },
    /// Place a pending order.
    Pending {
        /// Symbol name.
        symbol: String,
        /// Kind of pending order.
        kind: OrderKind,
        /// Volume in lots.
        volume: f64,
        /// Order price.
        price: f64,
        /// Stop-loss price, `0.0` for none.
        sl: f64,
        /// Take-profit price, `0.0` for none.
        tp: f64,
        /// Limit price for the stop-limit kinds; `0.0` otherwise.
        stop_limit: f64,
        /// Order comment; cut to 26 characters, keeping a trailing `#tag`.
        comment: String,
    },
    /// Close all of a position, or `volume` of it.
    ClosePosition {
        /// Ticket of the position to close.
        ticket: i64,
        /// Lots to close; `None` closes the whole position.
        volume: Option<f64>,
    },
    /// Cancel a pending order.
    CancelOrder {
        /// Ticket of the order to cancel.
        ticket: i64,
    },
    /// Change the stop-loss and take-profit of an open position.
    ModifyPosition {
        /// Ticket of the position to modify.
        ticket: i64,
        /// New stop-loss price, `0.0` for none.
        sl: f64,
        /// New take-profit price, `0.0` for none.
        tp: f64,
    },
    /// Change the price, stop-loss and take-profit of a pending order.
    ModifyOrder {
        /// Ticket of the order to modify.
        ticket: i64,
        /// New order price.
        price: f64,
        /// New stop-loss price, `0.0` for none.
        sl: f64,
        /// New take-profit price, `0.0` for none.
        tp: f64,
    },
}

/// The server's answer to an accepted trade request.
#[derive(Debug, Clone, PartialEq)]
pub struct Receipt {
    /// The server's result code for the request.
    pub retcode: u32,
    /// The order or position created or acted on. None when an entry was
    /// accepted but no new ticket could be found, which a host should treat
    /// as uncertain.
    pub ticket: Option<i64>,
    /// The deal produced, when the server reported one.
    pub deal: Option<i64>,
    /// The execution price, when the server reported one.
    pub price: Option<f64>,
}

struct TrackedMutation {
    command: Command,
    request_id: u32,
    client: Option<Client>,
    result: Option<Result<Receipt, SessionError>>,
}

impl TrackedMutation {
    async fn refresh(&mut self) -> Option<Result<Receipt, SessionError>> {
        if self.result.is_none() {
            let reply = self.client.as_ref()?.trade_receipt(self.request_id).await?;
            let result = if (10008..=10010).contains(&reply.retcode) || reply.retcode == 10025 {
                let acted_on = match self.command {
                    Command::ClosePosition { ticket, .. }
                    | Command::CancelOrder { ticket }
                    | Command::ModifyPosition { ticket, .. }
                    | Command::ModifyOrder { ticket, .. } => Some(ticket),
                    _ => None,
                };
                Ok(Receipt {
                    retcode: reply.retcode,
                    ticket: Some(reply.order).filter(|id| *id != 0).or(acted_on),
                    deal: Some(reply.deal).filter(|id| *id != 0),
                    price: Some(reply.price).filter(|price| *price != 0.0),
                })
            } else {
                Err(SessionError::Rejected {
                    retcode: reply.retcode,
                    message: format!("retcode {}", reply.retcode),
                })
            };
            self.result = Some(result);
            // Do not keep old sockets alive once their receipt was copied.
            self.client = None;
        }
        self.result.clone()
    }
}

/// The live connection and what was asked of it, shared with tick streams so
/// a stream follows the session across redials instead of holding on to the
/// socket it started with.
struct Live {
    client: Option<Client>,
    /// Incremented on every dial, so a stream can tell it must subscribe again.
    generation: u64,
    /// Symbols subscribed on the current client.
    subscribed: HashSet<String>,
}

/// A long-running account session that dials, redials and trades on demand.
///
/// No connection is made until the first call that needs one. Methods take
/// `&self`, so a `Session` can be shared between tasks (for example in an
/// `Arc`). It holds the account password, which the
/// [`Debug`](std::fmt::Debug) output never includes.
pub struct Session {
    login: u64,
    password: String,
    server: String,
    directory: Option<DirectoryConfig>,
    live: Arc<Mutex<Live>>,
    /// Symbols a host has streamed or re-asked for; kept across redials.
    interest: Arc<Mutex<HashSet<String>>>,
    backoff: Mutex<(u32, Option<(Instant, String)>)>,
    quiet: Mutex<QuoteWatchdog>,
    send_turn: Mutex<()>,
    mutations: Mutex<HashMap<String, TrackedMutation>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("login", &self.login)
            .field("server", &self.server)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Creates a session for `login` on `server`. Nothing is dialled yet; the
    /// gateway host is resolved through [`DirectoryConfig::from_env`] on the
    /// first connection.
    pub fn new(login: u64, password: String, server: String) -> Self {
        Self::build(login, password, server, None)
    }

    /// Like [`new`](Self::new), but resolves the gateway host through an
    /// explicit [`DirectoryConfig`] instead of the environment.
    pub fn with_directory(
        login: u64,
        password: String,
        server: String,
        directory: DirectoryConfig,
    ) -> Self {
        Self::build(login, password, server, Some(directory))
    }

    fn build(
        login: u64,
        password: String,
        server: String,
        directory: Option<DirectoryConfig>,
    ) -> Self {
        Self {
            login,
            password,
            server,
            directory,
            live: Arc::new(Mutex::new(Live {
                client: None,
                generation: 0,
                subscribed: HashSet::new(),
            })),
            interest: Arc::new(Mutex::new(HashSet::new())),
            backoff: Mutex::new((0, None)),
            quiet: Mutex::new(QuoteWatchdog::default()),
            send_turn: Mutex::new(()),
            mutations: Mutex::new(HashMap::new()),
        }
    }

    /// Drop the cached connection so the next call dials a fresh one.
    async fn reconnect(&self) -> Result<Client, SessionError> {
        {
            let mut live = self.live.lock().await;
            live.client = None;
            live.subscribed.clear();
        }
        self.client().await
    }

    async fn client(&self) -> Result<Client, SessionError> {
        let mut live = self.live.lock().await;
        if live.client.as_ref().is_some_and(|c| c.is_closed()) {
            // The socket died under us. Dial again rather than answer every
            // request with a timeout until the scheduled refresh.
            live.client = None;
            live.subscribed.clear();
        }
        if live.client.is_none() {
            {
                let b = self.backoff.lock().await;
                if let Some((until, cause)) = &b.1
                    && Instant::now() < *until
                {
                    let left = until.saturating_duration_since(Instant::now()).as_secs();
                    return Err(SessionError::Unavailable(format!(
                        "{cause}; waiting {left}s before dialling again after {} failed connection attempts",
                        b.0
                    )));
                }
            }
            let dial = match &self.directory {
                Some(dir) => {
                    Client::connect_with_directory(self.login, &self.password, &self.server, dir)
                        .await
                }
                None => Client::connect(self.login, &self.password, &self.server).await,
            };
            match dial {
                Ok(c) => {
                    live.client = Some(c);
                    live.generation += 1;
                    *self.backoff.lock().await = (0, None);
                }
                Err(e) => {
                    let mut b = self.backoff.lock().await;
                    b.0 = b.0.saturating_add(1);
                    let wait = RECONNECT_BACKOFF
                        .get((b.0 as usize).saturating_sub(1))
                        .copied()
                        .unwrap_or(*RECONNECT_BACKOFF.last().unwrap());
                    b.1 = Some((Instant::now() + Duration::from_secs(wait), e.to_string()));
                    return Err(SessionError::Unavailable(format!(
                        "{e}; next attempt in {wait}s"
                    )));
                }
            }
        }
        Ok(live.client.as_ref().unwrap().clone())
    }

    /// Subscribe `names` on `c` unless already subscribed on it. Returns the
    /// names subscribed by this call.
    async fn ensure_subscribed(&self, c: &Client, names: &[String]) -> Vec<String> {
        let fresh: Vec<String> = {
            let live = self.live.lock().await;
            names
                .iter()
                .filter(|s| !live.subscribed.contains(*s))
                .cloned()
                .collect()
        };
        if !fresh.is_empty() && c.subscribe(&fresh).await.is_ok() {
            self.live
                .lock()
                .await
                .subscribed
                .extend(fresh.iter().cloned());
            return fresh;
        }
        Vec::new()
    }

    /// Seconds the server clock runs ahead of UTC, once a session has dialled.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Unavailable`] if the session cannot connect
    /// or is backing off after a failed dial.
    pub async fn timezone_shift_seconds(&self) -> Result<i64, SessionError> {
        Ok(self.client().await?.timezone_shift_seconds())
    }

    /// Reads the account, positions, orders, quotes, symbols and derived tick
    /// values in one call, redialling first if the connection or its quote
    /// stream has stalled.
    ///
    /// Symbols with positions, orders or a prior host request are subscribed
    /// and given their full specification. Equity is balance plus floating
    /// profit. Times are UTC.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Unavailable`] if the session cannot connect, is
    /// backing off after a failed dial, or cannot read the account, and
    /// [`SessionError::Other`] if reading positions or orders fails.
    pub async fn snapshot(&self) -> Result<Snapshot, SessionError> {
        let mut c = self.client().await?;
        let mut refreshed = false;
        let stalled_read = c.request_silence().await;
        if !self.live.lock().await.subscribed.is_empty() || stalled_read >= QUOTE_REDIAL {
            let silence = if stalled_read >= QUOTE_REDIAL {
                c.quote_silence().max(stalled_read)
            } else {
                c.quote_silence()
            };
            let action = self.quiet.lock().await.observe(silence, Instant::now());
            match action {
                QuietAction::Redial => {
                    c = self.reconnect().await?;
                    refreshed = true;
                }
                QuietAction::Resubscribe => self.live.lock().await.subscribed.clear(),
                QuietAction::None => {}
            }
        }
        // Account metadata and command 4 are login snapshots. Live balances
        // come from the pushed book; repeated account requests add latency.
        let mut account = match c.cached_account().await {
            Some(account) => account,
            None => c
                .account()
                .await
                .map_err(|e| SessionError::Unavailable(e.to_string()))?,
        };
        let shift = account.timezone_shift_seconds;
        let mut positions = c.positions().await.map_err(other)?;
        for p in &mut positions {
            p.time -= shift;
        }
        let mut orders = c.orders().await.map_err(other)?;
        for o in &mut orders {
            o.time -= shift;
            if o.expiry > 0 {
                o.expiry -= shift;
            }
        }

        if let Some((balance, _)) = c.pushed_balance().await {
            account.balance = balance;
        }

        let mut wanted: Vec<String> = positions
            .iter()
            .map(|p| p.symbol.clone())
            .chain(orders.iter().map(|o| o.symbol.clone()))
            .chain(self.interest.lock().await.iter().cloned())
            .collect();
        wanted.sort();
        wanted.dedup();
        let pairs = self.load_specs(&c, &wanted, &account.currency).await;
        let mut streamed: Vec<String> = wanted
            .iter()
            .cloned()
            .chain(pairs.values().map(|p| p.name.clone()))
            .collect();
        streamed.sort();
        streamed.dedup();
        let fresh = self.ensure_subscribed(&c, &streamed).await;
        // Only a symbol subscribed just now is worth waiting for, and only
        // once, briefly: its first quote (or the closed market's last one)
        // follows the subscription. A symbol that has been subscribed a while
        // without a quote will not get one by asking again every snapshot.
        let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
        let mut quotes = HashMap::new();
        loop {
            for sym in &streamed {
                if let Some(x) = c.quote(sym).await.filter(|x| x.bid > 0.0 && x.ask > 0.0) {
                    quotes.insert(sym.clone(), x);
                }
            }
            let waiting = fresh.iter().any(|s| !quotes.contains_key(s));
            if !waiting || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let symbols = c.symbols().await;
        let tick_values = wanted
            .iter()
            .filter_map(|name| {
                let s = symbols.get(name).filter(|s| s.full)?;
                let rate = conversion_rate(&s.profit_currency, &account.currency, &pairs, &quotes)?;
                let v = tick_value(s, rate);
                (v > 0.0).then(|| (name.clone(), v))
            })
            .collect::<HashMap<String, f64>>();
        // The server sends a position's profit only when the position changes;
        // the web terminal's own client works it out on every quote.
        for p in &mut positions {
            // The same tick the tick value was worked out for: a symbol record
            // can carry tick size 0 (e.g. spot gold on some brokers), then the point.
            let (Some(q), Some(tv), Some(ts)) = (
                quotes.get(&p.symbol),
                tick_values.get(&p.symbol),
                symbols.get(&p.symbol).map(|s| {
                    if s.tick_size > 0.0 {
                        s.tick_size
                    } else {
                        s.point
                    }
                }),
            ) else {
                continue;
            };
            if ts > 0.0 && q.bid > 0.0 && q.ask > 0.0 {
                let (close, sign) = if p.side == 0 {
                    (q.bid, 1.0)
                } else {
                    (q.ask, -1.0)
                };
                p.profit = (close - p.price) * sign / ts * tv * p.volume;
            }
        }
        let floating: f64 = positions
            .iter()
            .map(|p| p.profit + p.swap + p.commission)
            .sum();
        account.equity = account.balance + floating;
        Ok(Snapshot {
            account,
            positions,
            orders,
            quotes,
            symbols,
            tick_values,
            timestamp_ms: now_ms(),
            refreshed,
        })
    }

    /// Read full specifications for `wanted` that lack one, and for the
    /// currency pairs that convert their profit currency to `deposit`.
    /// Returns the conversion pair chosen for each profit currency.
    async fn load_specs(
        &self,
        c: &Client,
        wanted: &[String],
        deposit: &str,
    ) -> HashMap<String, Symbol> {
        let listed = c.symbols().await;
        let missing: Vec<String> = wanted
            .iter()
            .filter(|n| listed.get(*n).is_some_and(|s| !s.full))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let _ = c.symbol_info(&missing).await;
        }
        let listed = c.symbols().await;
        let currencies: HashSet<String> = wanted
            .iter()
            .filter_map(|n| {
                listed
                    .get(n)
                    .filter(|s| s.full)
                    .map(|s| s.profit_currency.clone())
            })
            .filter(|p| !p.is_empty() && p != deposit)
            .collect();
        let mut candidates: Vec<String> = Vec::new();
        for p in &currencies {
            candidates.extend(
                pair_candidates(&listed, p, deposit)
                    .into_iter()
                    .filter(|n| !listed[n].full),
            );
        }
        if !candidates.is_empty() {
            let _ = c.symbol_info(&candidates).await;
        }
        let listed = c.symbols().await;
        currencies
            .into_iter()
            .filter_map(|p| {
                let pair = pair_candidates(&listed, &p, deposit)
                    .into_iter()
                    .map(|n| &listed[&n])
                    .find(|s| s.full && pair_direction(s, &p, deposit).is_some())?;
                Some((p, pair.clone()))
            })
            .collect()
    }

    /// Candles of `tf` ("M1", "M5", "M15", "M30", "H1", "H4", "D1") with
    /// `from <= time < to`. Times in and out are UTC.
    ///
    /// `tf_seconds` is the timeframe's length in seconds; the window is cut to
    /// at most 5000 bars ending at `to`.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Unavailable`] if the session cannot connect, and
    /// [`SessionError::Other`] if the candle request fails.
    pub async fn history(
        &self,
        symbol: &str,
        tf: &str,
        tf_seconds: i64,
        from: i64,
        to: i64,
    ) -> Result<Vec<Candle>, SessionError> {
        let c = self.client().await?;
        let shift = c.timezone_shift_seconds();
        // Asked for the window itself: this used to count back from now, so
        // any range older than the latest candles came back empty.
        let from = from.max(to - tf_seconds.max(1) * 5000);
        let rows = c
            .candles_between(symbol, tf, from + shift, to + shift)
            .await
            .map_err(other)?;
        Ok(rows
            .into_iter()
            .map(|mut r| {
                r.time -= shift;
                r
            })
            .filter(|r| r.time >= from && r.time < to)
            .collect())
    }

    /// The last `count` candles, optionally all before `before`. Times in
    /// and out are UTC.
    ///
    /// `before` is an exclusive UTC upper bound; with `None` the newest candles
    /// are returned.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Unavailable`] if the session cannot connect, and
    /// [`SessionError::Other`] if the candle request fails.
    pub async fn history_latest(
        &self,
        symbol: &str,
        tf: &str,
        count: usize,
        before: Option<i64>,
    ) -> Result<Vec<Candle>, SessionError> {
        let c = self.client().await?;
        let shift = c.timezone_shift_seconds();
        // The server's candles are on its own clock: "now" there is ahead of
        // UTC by the shift, and a window ending at UTC now left out the most
        // recent hours.
        let (from, to) = rates_window(
            tf,
            count,
            before.map(|b| b + shift),
            now_ms() / 1000 + shift,
        );
        let mut rows = c
            .candles_between(symbol, tf, from, to)
            .await
            .map_err(other)?;
        for r in &mut rows {
            r.time -= shift;
        }
        if let Some(b) = before {
            rows.retain(|r| r.time < b);
        }
        if rows.len() > count {
            rows = rows[rows.len() - count..].to_vec();
        }
        Ok(rows)
    }

    /// Deals executed with `from <= time < to`. Times in and out are UTC;
    /// `Deal::time` and `Deal::time_ms` are converted.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Unavailable`] if the session cannot connect, and
    /// [`SessionError::Other`] if the history request fails or times out.
    pub async fn deals(&self, from: i64, to: i64) -> Result<Vec<Deal>, SessionError> {
        let c = self.client().await?;
        let shift = c.timezone_shift_seconds();
        let window = |t: i64| (t + shift).clamp(0, u32::MAX as i64) as u32;
        let rows = c.deals(window(from), window(to)).await.map_err(other)?;
        Ok(rows
            .into_iter()
            .map(|mut d| {
                d.time -= shift;
                d.time_ms -= shift * 1000;
                d
            })
            .filter(|d| d.time >= from && d.time < to)
            .collect())
    }

    /// A live stream of quotes: each symbol is emitted when its quote moves.
    /// It stays open and follows the session across redials, subscribing
    /// again on each new connection. It never dials by itself.
    ///
    /// Only quotes with a positive bid and ask that are newer than the last one
    /// emitted for that symbol are produced.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Unavailable`] if the session cannot connect when
    /// the stream is created.
    pub async fn ticks(
        &self,
        symbols: &[String],
    ) -> Result<impl Stream<Item = Quote> + Send + 'static, SessionError> {
        let c = self.client().await?;
        self.interest.lock().await.extend(symbols.iter().cloned());
        self.ensure_subscribed(&c, symbols).await;
        let wanted: Vec<String> = symbols.to_vec();
        let live = self.live.clone();
        let generation = live.lock().await.generation;
        let seen: HashMap<String, i64> = HashMap::new();
        Ok(stream::unfold(
            (live, generation, wanted, seen, Vec::<Quote>::new()),
            |(live, mut generation, wanted, mut seen, mut queue)| async move {
                loop {
                    if let Some(q) = queue.pop() {
                        return Some((q, (live, generation, wanted, seen, queue)));
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let (c, current) = {
                        let g = live.lock().await;
                        (g.client.clone(), g.generation)
                    };
                    let Some(c) = c.filter(|c| !c.is_closed()) else {
                        continue;
                    };
                    if current != generation {
                        let fresh: Vec<String> = {
                            let g = live.lock().await;
                            wanted
                                .iter()
                                .filter(|s| !g.subscribed.contains(*s))
                                .cloned()
                                .collect()
                        };
                        if fresh.is_empty() || c.subscribe(&fresh).await.is_ok() {
                            live.lock().await.subscribed.extend(fresh);
                            generation = current;
                        }
                    }
                    for s in &wanted {
                        let Some(q) = c.quote(s).await else { continue };
                        if q.bid <= 0.0 || q.ask <= 0.0 {
                            continue;
                        }
                        if q.time_ms > seen.get(s).copied().unwrap_or(0) {
                            seen.insert(s.clone(), q.time_ms);
                            queue.push(q);
                        }
                    }
                }
            },
        ))
    }

    /// Send the complete subscription again, including already known symbols.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Unavailable`] if the session cannot connect, and
    /// [`SessionError::Other`] if the subscription cannot be sent.
    pub async fn resubscribe(&self, symbols: &[String]) -> Result<(), SessionError> {
        let c = self.client().await?;
        self.interest.lock().await.extend(symbols.iter().cloned());
        c.subscribe(symbols).await.map_err(other)?;
        self.live
            .lock()
            .await
            .subscribed
            .extend(symbols.iter().cloned());
        Ok(())
    }

    /// The broker's result for the trade sent under `mutation_id`.
    ///
    /// Returns `Ok(None)` if the id is unknown or the broker has not yet given
    /// a final answer, and `Ok(Some(receipt))` once it accepted the request.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Rejected`] if the broker refused the request, or
    /// the error recorded by [`settled`](Self::settled).
    pub async fn receipt(&self, mutation_id: &str) -> Result<Option<Receipt>, SessionError> {
        let mut mutations = self.mutations.lock().await;
        match mutations.get_mut(mutation_id) {
            Some(mutation) => mutation.refresh().await.transpose(),
            None => Ok(None),
        }
    }

    /// The host has durably matched this mutation to its broker result.
    ///
    /// Records `result` for `mutation_id` and releases the connection held to
    /// collect its receipt, so a later trade may be sent. Unknown ids are
    /// ignored.
    pub async fn settled(&self, mutation_id: &str, result: Result<Receipt, SessionError>) {
        let mut mutations = self.mutations.lock().await;
        if let Some(mutation) = mutations.get_mut(mutation_id) {
            if let Some(client) = mutation.client.take() {
                client.settle_trade(mutation.request_id).await;
            }
            mutation.result = Some(result);
        }
    }

    /// Sends `cmd` under a freshly generated mutation id and waits for the
    /// broker's answer.
    ///
    /// # Errors
    ///
    /// As [`send_with_id`](Self::send_with_id).
    pub async fn send(&self, cmd: &Command) -> Result<Receipt, SessionError> {
        self.send_with_id(cmd, &format!("webterm-{:016x}", rand::random::<u64>()))
            .await
    }

    /// Reusing an id returns its recorded result and never transmits twice.
    /// The gate remains closed when this future is dropped after transmission.
    ///
    /// Waits up to 25 seconds for the broker's answer. Only one trade is in
    /// flight at a time: another is refused until the earlier one has a final
    /// result.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Unavailable`] if the session cannot connect or an
    /// earlier trade still awaits its broker result,
    /// [`SessionError::Rejected`] if the broker refuses the request, and
    /// [`SessionError::Other`] if `mutation_id` was used for a different
    /// command, the target position or order does not exist, the request cannot
    /// be sent, or no final answer arrives in time.
    pub async fn send_with_id(
        &self,
        cmd: &Command,
        mutation_id: &str,
    ) -> Result<Receipt, SessionError> {
        let _turn = self.send_turn.lock().await;
        {
            let mut mutations = self.mutations.lock().await;
            if let Some(previous) = mutations.get_mut(mutation_id) {
                if previous.command != *cmd {
                    return Err(other("mutation id already used for another command"));
                }
                return previous
                    .refresh()
                    .await
                    .unwrap_or_else(|| Err(other("trade still awaiting its broker result")));
            }
            for previous in mutations.values_mut() {
                if previous.refresh().await.is_none() {
                    return Err(SessionError::Unavailable(
                        "previous trade still awaiting its broker result".into(),
                    ));
                }
            }
        }
        let c = self.client().await?;
        let request_id = c.next_trade_id().await.map_err(other)?;
        let op = match cmd {
            Command::Market {
                symbol,
                side,
                volume,
                sl,
                tp,
                comment,
            } => {
                let _ = c.subscribe(std::slice::from_ref(symbol)).await;
                let spec = full_spec(&c, symbol).await;
                let digits = spec.as_ref().map(|x| x.digits).unwrap_or(2);
                let (action, fill, deviation) = market_terms(spec.as_ref());
                // Request and Instant execution modes supply a price; Market/Exchange modes leave it zero.
                let price = if action <= 2 {
                    c.wait_quote(symbol)
                        .await
                        .ok()
                        .map(|q| if *side == Side::Buy { q.ask } else { q.bid })
                        .unwrap_or(0.0)
                } else {
                    0.0
                };
                let code = if *side == Side::Buy {
                    TYPE_BUY
                } else {
                    TYPE_SELL
                };
                pack_op(
                    symbol,
                    request_id,
                    action,
                    *volume,
                    digits,
                    code,
                    price,
                    *sl,
                    *tp,
                    0,
                    fill,
                    &short_comment(comment),
                    0,
                    0.0,
                    deviation,
                )
            }
            Command::Pending {
                symbol,
                kind,
                volume,
                price,
                sl,
                tp,
                stop_limit,
                comment,
            } => {
                let _ = c.subscribe(std::slice::from_ref(symbol)).await;
                let digits = c.symbol(symbol).await.map(|x| x.digits).unwrap_or(2);
                pack_op(
                    symbol,
                    request_id,
                    TRADE_PENDING,
                    *volume,
                    digits,
                    kind.code(),
                    *price,
                    *sl,
                    *tp,
                    0,
                    FILL_RETURN,
                    &short_comment(comment),
                    0,
                    *stop_limit,
                    0,
                )
            }
            Command::ClosePosition { ticket, volume } => {
                let positions = c.positions().await.map_err(other)?;
                let p = positions
                    .iter()
                    .find(|p| p.ticket == *ticket)
                    .ok_or_else(|| other("position not found"))?;
                let spec = full_spec(&c, &p.symbol).await;
                let digits = spec.as_ref().map(|x| x.digits).unwrap_or(2);
                let (action, fill, _) = market_terms(spec.as_ref());
                let price = match action {
                    // The terminal's close helper retains the position price for Market.
                    3 => p.price,
                    4 => 0.0,
                    _ => c
                        .wait_quote(&p.symbol)
                        .await
                        .ok()
                        .map(|q| if p.side == 0 { q.bid } else { q.ask })
                        .unwrap_or(p.price),
                };
                let code = if p.side == 0 { TYPE_SELL } else { TYPE_BUY };
                pack_op(
                    &p.symbol,
                    request_id,
                    action,
                    volume.unwrap_or(p.volume),
                    digits,
                    code,
                    price,
                    0.0,
                    0.0,
                    0,
                    fill,
                    "",
                    *ticket as u64,
                    0.0,
                    u32::from(action == 2),
                )
            }
            Command::CancelOrder { ticket } => {
                let orders = c.orders().await.map_err(other)?;
                let o = orders
                    .iter()
                    .find(|o| o.ticket == *ticket)
                    .ok_or_else(|| other("order not found"))?;
                let digits = c.symbol(&o.symbol).await.map(|x| x.digits).unwrap_or(2);
                let mut op = pack_op(
                    &o.symbol,
                    request_id,
                    TRADE_CANCEL,
                    o.volume,
                    digits,
                    o.kind,
                    o.price,
                    o.sl,
                    o.tp,
                    *ticket as u64,
                    FILL_FOK,
                    "",
                    0,
                    o.stop_limit,
                    0,
                );
                set_op_expiration(&mut op, o.expiration_type, o.expiry as u32);
                op
            }
            Command::ModifyPosition { ticket, sl, tp } => {
                let positions = c.positions().await.map_err(other)?;
                let p = positions
                    .iter()
                    .find(|p| p.ticket == *ticket)
                    .ok_or_else(|| other("position not found"))?;
                let digits = c.symbol(&p.symbol).await.map(|x| x.digits).unwrap_or(2);
                pack_op(
                    &p.symbol,
                    request_id,
                    TRADE_MODIFY,
                    p.volume,
                    digits,
                    p.side,
                    p.price,
                    *sl,
                    *tp,
                    0,
                    FILL_FOK,
                    "",
                    *ticket as u64,
                    0.0,
                    0,
                )
            }
            Command::ModifyOrder {
                ticket,
                price,
                sl,
                tp,
            } => {
                let orders = c.orders().await.map_err(other)?;
                let o = orders
                    .iter()
                    .find(|o| o.ticket == *ticket)
                    .ok_or_else(|| other("order not found"))?;
                let digits = c.symbol(&o.symbol).await.map(|x| x.digits).unwrap_or(2);
                let mut op = pack_op(
                    &o.symbol,
                    request_id,
                    TRADE_MODIFY_ORDER,
                    o.volume,
                    digits,
                    o.kind,
                    *price,
                    *sl,
                    *tp,
                    *ticket as u64,
                    FILL_FOK,
                    &o.comment,
                    0,
                    o.stop_limit,
                    0,
                );
                set_op_expiration(&mut op, o.expiration_type, o.expiry as u32);
                op
            }
        };
        {
            let mut mutations = self.mutations.lock().await;
            c.submit_op(&op).await.map_err(other)?;
            // There is no await between enqueueing and recording ownership.
            mutations.insert(
                mutation_id.to_owned(),
                TrackedMutation {
                    command: cmd.clone(),
                    request_id,
                    client: Some(c.clone()),
                    result: None,
                },
            );
        }
        c.wait_trade(request_id, Duration::from_secs(25))
            .await
            .map_err(other)?;
        if let Some(receipt) = self.receipt(mutation_id).await? {
            return Ok(receipt);
        }
        Err(other("trade still awaiting its broker result"))
    }
}

async fn full_spec(c: &Client, name: &str) -> Option<Symbol> {
    match c.symbol(name).await.filter(|s| s.full) {
        Some(s) => Some(s),
        None => c
            .symbol_info(&[name.to_string()])
            .await
            .ok()
            .and_then(|v| v.into_iter().next()),
    }
}

/// Action, filling and deviation for a deal, as the web terminal's own client
/// chooses them: the symbol's execution mode decides the action, and a symbol
/// that allows only immediate-or-cancel refuses fill-or-kill without a word
/// (e.g. spot gold on some retail demo servers).
fn market_terms(spec: Option<&Symbol>) -> (u32, u32, u32) {
    let Some(s) = spec.filter(|s| s.full) else {
        return (TRADE_MARKET, FILL_FOK, 0);
    };
    let action = s.execution_mode + 1;
    if s.execution_mode >= 2 {
        let fill = if s.filling_flags & 2 != 0 {
            1
        } else if s.filling_flags & 1 != 0 {
            FILL_FOK
        } else {
            FILL_RETURN
        };
        (action, fill, 0)
    } else {
        (action, FILL_FOK, 0)
    }
}

/// Cut to what the server accepts, from the label: a trailing "#tag" is how
/// a host finds its order again, and cutting from the end removed it (Rickys
/// and DS Zone orders on 29 Sep kept 3 and 6 of its 8 characters).
fn short_comment(comment: &str) -> String {
    if comment.chars().count() <= MAX_COMMENT_CHARS {
        return comment.to_string();
    }
    match comment.rsplit_once('#') {
        Some((label, tag)) if tag.chars().count() + 1 < MAX_COMMENT_CHARS => {
            let room = MAX_COMMENT_CHARS - tag.chars().count() - 1;
            let label: String = label.chars().take(room).collect();
            format!("{}#{tag}", label.trim_end())
        }
        _ => comment.chars().take(MAX_COMMENT_CHARS).collect(),
    }
}

/// The seconds window that holds the last `count` candles of `tf` ending at
/// `before` (or now). Scrolling back asks for twice the span plus a weekend,
/// so a closed market does not leave the chart short; callers keep only the
/// last `count`.
fn rates_window(tf: &str, count: usize, before: Option<i64>, now: i64) -> (i64, i64) {
    let sec: i64 = match tf {
        "M1" => 60,
        "M5" => 300,
        "M15" => 900,
        "M30" => 1800,
        "H1" => 3600,
        "H4" => 14400,
        "D1" => 86400,
        _ => 300,
    };
    match before {
        // The latest candles: the window charts have always loaded with.
        None => (now - (count as i64 + 10) * sec, now),
        Some(to) => (to - (count as i64 + 10) * sec * 2 - 3 * 86400, to),
    }
}

/// Currency pairs, by name, that could convert between `a` and `b`: shortest
/// name first, so a plain "GBPUSD" wins over a suffixed variant.
fn pair_candidates(listed: &HashMap<String, Symbol>, a: &str, b: &str) -> Vec<String> {
    let (ab, ba) = (format!("{a}{b}"), format!("{b}{a}"));
    let mut v: Vec<String> = listed
        .values()
        .filter(|s| {
            matches!(s.calc_mode, 0 | 5) && (s.name.starts_with(&ab) || s.name.starts_with(&ba))
        })
        .map(|s| s.name.clone())
        .collect();
    v.sort_by(|x, y| x.len().cmp(&y.len()).then_with(|| x.cmp(y)));
    v
}

/// Some(true) when `pair` quotes `from` in `to`, Some(false) when it quotes
/// `to` in `from`.
fn pair_direction(pair: &Symbol, from: &str, to: &str) -> Option<bool> {
    if pair.base_currency == from && pair.profit_currency == to {
        Some(true)
    } else if pair.base_currency == to && pair.profit_currency == from {
        Some(false)
    } else {
        None
    }
}

/// Units of `to` per unit of `from`, priced on the side that makes a loss
/// larger, as the terminal prices risk.
fn conversion_rate(
    from: &str,
    to: &str,
    pairs: &HashMap<String, Symbol>,
    quotes: &HashMap<String, Quote>,
) -> Option<f64> {
    if from == to {
        return Some(1.0);
    }
    let pair = pairs.get(from)?;
    let q = quotes
        .get(&pair.name)
        .filter(|q| q.bid > 0.0 && q.ask > 0.0)?;
    Some(if pair_direction(pair, from, to)? {
        q.ask
    } else {
        1.0 / q.bid
    })
}

/// Money per tick per lot in the account currency, given the rate from the
/// symbol's profit currency. Forex and CFD modes derive it from contract size
/// and tick size; other modes carry it in the specification.
fn tick_value(s: &Symbol, rate: f64) -> f64 {
    let tick = if s.tick_size > 0.0 {
        s.tick_size
    } else {
        s.point
    };
    let v = match s.calc_mode {
        0 | 2 | 3 | 4 | 5 | 32 => tick * s.contract_size * rate,
        _ => s.tick_value * rate,
    };
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn retry_wait_keeps_the_failure_that_started_the_backoff() {
        let session = Session::new(7, "unused".into(), "Example-Demo".into());
        let cause = "authentication refused with status 11";
        *session.backoff.lock().await = (
            2,
            Some((Instant::now() + Duration::from_secs(30), cause.into())),
        );
        for _ in 0..2 {
            let Err(SessionError::Unavailable(message)) = session.client().await else {
                panic!("a retry during backoff must return the saved connection failure");
            };
            assert!(message.contains(cause), "lost cause: {message}");
            assert!(message.contains("waiting "), "lost countdown: {message}");
            assert!(message.contains("2 failed connection attempts"));
        }
        assert!(session.live.lock().await.client.is_none());
    }

    #[test]
    fn quote_watchdog_resubscribes_then_redials_with_a_closed_market_cooldown() {
        let mut watchdog = QuoteWatchdog::default();
        let start = Instant::now();
        assert_eq!(
            watchdog.observe(Duration::from_secs(59), start),
            QuietAction::None
        );
        assert_eq!(
            watchdog.observe(Duration::from_secs(60), start),
            QuietAction::Resubscribe
        );
        assert_eq!(
            watchdog.observe(Duration::from_secs(61), start + Duration::from_secs(1)),
            QuietAction::None
        );
        let redial = start + Duration::from_secs(120);
        assert_eq!(
            watchdog.observe(Duration::from_secs(180), redial),
            QuietAction::Redial
        );
        assert_ne!(
            watchdog.observe(Duration::from_secs(180), redial + Duration::from_secs(180)),
            QuietAction::Redial
        );
        assert_ne!(
            watchdog.observe(Duration::from_secs(600), redial + Duration::from_secs(600)),
            QuietAction::Redial
        );
        assert_eq!(
            watchdog.observe(Duration::from_secs(900), redial + Duration::from_secs(900)),
            QuietAction::Redial
        );
        assert_eq!(
            watchdog.observe(Duration::ZERO, redial + Duration::from_secs(901)),
            QuietAction::None
        );
    }

    async fn fake_session(c: Client) -> Arc<Session> {
        let session = Arc::new(Session::new(7, "unused".into(), "Example-Demo".into()));
        session.live.lock().await.client = Some(c);
        session
    }

    #[tokio::test]
    async fn modify_cancel_and_close_use_the_login_book_before_any_push() {
        use crate::client::testing::*;
        use crate::protocol::*;
        let (c, mut wire) = client();
        let session = fake_session(c.clone()).await;
        let commands = [
            Command::ModifyPosition {
                ticket: 7,
                sl: 1980.0,
                tp: 2020.0,
            },
            Command::ModifyOrder {
                ticket: 42,
                price: 1950.0,
                sl: 1940.0,
                tp: 1960.0,
            },
            Command::ClosePosition {
                ticket: 7,
                volume: None,
            },
            Command::CancelOrder { ticket: 42 },
        ];
        for (index, command) in commands.iter().enumerate() {
            let sending = session.clone();
            let owned_command = command.clone();
            let id = format!("change-{index}");
            let send_id = id.clone();
            let task =
                tokio::spawn(async move { sending.send_with_id(&owned_command, &send_id).await });
            let op = loop {
                let outbound = wire.recv().await.unwrap();
                match u16::from_le_bytes(outbound[2..4].try_into().unwrap()) {
                    CMD_POSITIONS => {
                        let mut book = login_book();
                        let order = &mut book[8 + crate::parse::pos_size()..];
                        order[140..144].copy_from_slice(&1_790_784_000u32.to_le_bytes());
                        order[148..152].copy_from_slice(&6u32.to_le_bytes());
                        order[156..160].copy_from_slice(&3u32.to_le_bytes());
                        order[172..180].copy_from_slice(&1890.0f64.to_le_bytes());
                        order[188..196].copy_from_slice(&1880.0f64.to_le_bytes());
                        order[196..204].copy_from_slice(&1920.0f64.to_le_bytes());
                        order[240..304]
                            .copy_from_slice(&utf16_le("original ownership #deadbeef", 64));
                        receive(&c, frame(CMD_POSITIONS, book)).await;
                    }
                    CMD_SUBSCRIBE => {}
                    CMD_TRADE => break outbound[4..].to_vec(),
                    command => panic!("unexpected broker request {command}"),
                }
            };
            assert_eq!(from_utf16_le(&op[8..72]), "XAUUSD");
            assert_eq!(u32::from_le_bytes(op[80..84].try_into().unwrap()), 2);
            let action = u32::from_le_bytes(op[4..8].try_into().unwrap());
            assert_eq!(
                action,
                [TRADE_MODIFY, TRADE_MODIFY_ORDER, TRADE_MARKET, TRADE_CANCEL][index]
            );
            assert_eq!(
                u32::from_le_bytes(op[104..108].try_into().unwrap()),
                if index == 2 { 3 } else { 0 },
                "only a close request carries the close flag"
            );
            if index == 2 {
                assert_eq!(
                    u64::from_le_bytes(op[72..80].try_into().unwrap()),
                    2_000_000
                );
                assert_eq!(
                    u32::from_le_bytes(op[96..100].try_into().unwrap()),
                    1,
                    "close must use the symbol's IOC filling mode"
                );
                assert_eq!(u64::from_le_bytes(op[228..236].try_into().unwrap()), 7);
                assert_eq!(f64::from_le_bytes(op[112..120].try_into().unwrap()), 2001.0);
            }
            assert_eq!(u32::from_le_bytes(op[144..148].try_into().unwrap()), 0);
            if index != 2 {
                assert_eq!(
                    u32::from_le_bytes(op[96..100].try_into().unwrap()),
                    FILL_FOK
                );
            }
            if index == 0 {
                assert_eq!(u64::from_le_bytes(op[84..92].try_into().unwrap()), 0);
                assert_eq!(u64::from_le_bytes(op[228..236].try_into().unwrap()), 7);
                assert_eq!(f64::from_le_bytes(op[112..120].try_into().unwrap()), 2001.0);
            }
            if index == 1 || index == 3 {
                assert_eq!(u64::from_le_bytes(op[84..92].try_into().unwrap()), 42);
                assert_eq!(u32::from_le_bytes(op[92..96].try_into().unwrap()), 6);
                assert_eq!(u32::from_le_bytes(op[100..104].try_into().unwrap()), 3);
                assert_eq!(f64::from_le_bytes(op[120..128].try_into().unwrap()), 1890.0);
                assert_eq!(
                    u32::from_le_bytes(op[244..248].try_into().unwrap()),
                    1_790_784_000
                );
            }
            if index == 1 {
                assert_eq!(from_utf16_le(&op[164..228]), "original ownership #deadbeef");
            }
            if index == 3 {
                assert_eq!(f64::from_le_bytes(op[128..136].try_into().unwrap()), 1880.0);
                assert_eq!(f64::from_le_bytes(op[136..144].try_into().unwrap()), 1920.0);
            }
            let request_id = u32::from_le_bytes(op[..4].try_into().unwrap());
            receive(&c, frame(CMD_TRADE, 0u32.to_le_bytes().to_vec())).await;
            receive(&c, event(request_id, 10009, 0, 0)).await;
            let result = task.await.unwrap().unwrap();
            assert_eq!(
                result.ticket,
                Some(if index == 0 || index == 2 { 7 } else { 42 })
            );
            assert_eq!(session.send_with_id(command, &id).await.unwrap(), result);
            assert!(
                wire.try_recv().is_err(),
                "cached receipt must not send another mutation"
            );
        }
    }

    #[tokio::test]
    async fn execution_modes_use_expected_entry_and_close_wire_prices() {
        use crate::client::testing::*;
        use crate::protocol::*;
        for execution_mode in 0..=3 {
            for side in [Side::Buy, Side::Sell] {
                let (c, mut wire) = client_with_execution(execution_mode);
                let session = fake_session(c.clone()).await;
                for close in [false, true] {
                    let command = if close {
                        Command::ClosePosition {
                            ticket: 7,
                            volume: Some(0.01),
                        }
                    } else {
                        Command::Market {
                            symbol: "XAUUSD".into(),
                            side,
                            volume: 0.02,
                            sl: 1990.0,
                            tp: 2010.0,
                            comment: "entry".into(),
                        }
                    };
                    let sending = session.clone();
                    let task = tokio::spawn(async move { sending.send(&command).await });
                    let op = loop {
                        let outbound = wire.recv().await.unwrap();
                        match u16::from_le_bytes(outbound[2..4].try_into().unwrap()) {
                            CMD_SUBSCRIBE => {}
                            CMD_POSITIONS => receive(&c, frame(CMD_POSITIONS, login_book())).await,
                            CMD_TRADE => break outbound[4..].to_vec(),
                            command => panic!("unexpected broker request {command}"),
                        }
                    };
                    assert_eq!(op.len(), OP_SIZE);
                    assert_eq!(
                        u32::from_le_bytes(op[4..8].try_into().unwrap()),
                        execution_mode + 1
                    );
                    let expected_price = match (execution_mode, close) {
                        (3, _) | (2, false) => 0.0,
                        (2, true) => 2001.0,
                        (_, true) => 2000.0,
                        (_, false) if side == Side::Buy => 2001.0,
                        _ => 2000.0,
                    };
                    assert_eq!(
                        f64::from_le_bytes(op[112..120].try_into().unwrap()),
                        expected_price
                    );
                    assert_eq!(
                        u32::from_le_bytes(op[104..108].try_into().unwrap()),
                        if close { 3 } else { 2 }
                    );
                    assert_eq!(
                        u64::from_le_bytes(op[228..236].try_into().unwrap()),
                        if close { 7 } else { 0 }
                    );
                    assert_eq!(
                        f64::from_le_bytes(op[128..136].try_into().unwrap()),
                        if close { 0.0 } else { 1990.0 }
                    );
                    assert_eq!(
                        f64::from_le_bytes(op[136..144].try_into().unwrap()),
                        if close { 0.0 } else { 2010.0 }
                    );
                    assert_eq!(
                        u32::from_le_bytes(op[144..148].try_into().unwrap()),
                        u32::from(close && execution_mode == 1)
                    );
                    let id = u32::from_le_bytes(op[..4].try_into().unwrap());
                    receive(&c, frame(CMD_TRADE, 0u32.to_le_bytes().to_vec())).await;
                    receive(&c, event(id, 10009, 42, 91)).await;
                    assert!(task.await.unwrap().is_ok());
                }
            }
        }
    }

    #[tokio::test]
    async fn snapshot_uses_pushed_balance_and_live_profit_then_removes_a_full_close() {
        use crate::client::testing::*;
        use crate::protocol::*;
        let (c, mut wire) = client();
        let session = fake_session(c.clone()).await;
        receive(&c, deal_push(1005.0, 0)).await;
        let reading = session.clone();
        let task = tokio::spawn(async move { reading.snapshot().await });
        let request = wire.recv().await.unwrap();
        assert_eq!(
            u16::from_le_bytes(request[2..4].try_into().unwrap()),
            CMD_POSITIONS
        );
        receive(&c, frame(CMD_POSITIONS, login_book())).await;
        let first = task.await.unwrap().unwrap();
        assert_eq!(first.positions.len(), 1);
        assert_eq!(first.account.balance, 1005.0);
        assert!((first.positions[0].profit + 2.0).abs() < 1e-8);
        assert!((first.account.equity - 1003.0).abs() < 1e-8);
        receive(&c, deal_push(1007.0, 7)).await;
        let closed = session.snapshot().await.unwrap();
        assert!(closed.positions.is_empty());
        assert_eq!(
            (closed.account.balance, closed.account.equity),
            (1007.0, 1007.0)
        );
        while let Ok(request) = wire.try_recv() {
            assert_eq!(
                u16::from_le_bytes(request[2..4].try_into().unwrap()),
                CMD_SUBSCRIBE,
                "account metadata and the login book should not be requested again"
            );
        }
    }

    #[tokio::test]
    async fn cancelled_session_mutation_retains_id_and_accepts_authoritative_settlement() {
        use crate::client::testing::*;
        use crate::protocol::*;
        let (c, mut wire) = client();
        let session = fake_session(c.clone()).await;
        let command = Command::Market {
            symbol: "XAUUSD".into(),
            side: Side::Buy,
            volume: 0.01,
            sl: 0.0,
            tp: 0.0,
            comment: "gd:mine".into(),
        };
        let sending = session.clone();
        let send_command = command.clone();
        let task = tokio::spawn(async move { sending.send_with_id(&send_command, "mine").await });
        loop {
            let outbound = wire.recv().await.unwrap();
            if u16::from_le_bytes(outbound[2..4].try_into().unwrap()) == CMD_TRADE {
                break;
            }
        }
        receive(&c, frame(CMD_TRADE, 0u32.to_le_bytes().to_vec())).await;
        task.abort();
        let _ = task.await;
        assert!(session.receipt("mine").await.unwrap().is_none());
        assert!(session.send_with_id(&command, "next").await.is_err());
        assert!(session.send_with_id(&command, "mine").await.is_err());
        assert!(wire.try_recv().is_err());
        let result = Receipt {
            retcode: 0,
            ticket: Some(42),
            deal: Some(91),
            price: Some(2001.0),
        };
        session.settled("unrelated", Ok(result.clone())).await;
        assert!(session.receipt("mine").await.unwrap().is_none());
        session.settled("mine", Ok(result.clone())).await;
        assert_eq!(session.receipt("mine").await.unwrap(), Some(result.clone()));
        assert_eq!(
            session.send_with_id(&command, "mine").await.unwrap(),
            result
        );
        assert!(
            session
                .send_with_id(&Command::CancelOrder { ticket: 42 }, "mine")
                .await
                .is_err()
        );
    }

    #[test]
    fn protocol_codes_round_trip_through_the_kinds() {
        for code in 2..=7 {
            assert_eq!(OrderKind::from_code(code).code(), code);
        }
        assert_eq!(Side::from_code(0), Side::Buy);
        assert_eq!(Side::from_code(1), Side::Sell);
    }

    #[test]
    fn scrolling_back_asks_for_candles_before_the_oldest_one_shown() {
        let now = 1_790_000_000;
        let before = now - 30 * 86400;
        let (from, to) = rates_window("H1", 100, Some(before), now);
        assert_eq!(
            to, before,
            "the window ends where the chart's oldest candle is, not now"
        );
        assert!(
            to - from >= 100 * 3600,
            "the window holds the candles asked for"
        );
        assert_eq!(
            rates_window("M5", 10, None, now),
            (now - 20 * 300, now),
            "the latest candles use the usual window"
        );
    }

    fn fx(name: &str, base: &str, profit: &str, contract: f64, digits: u32) -> Symbol {
        Symbol {
            name: name.into(),
            base_currency: base.into(),
            profit_currency: profit.into(),
            contract_size: contract,
            digits,
            point: 10f64.powi(-(digits as i32)),
            full: true,
            ..Default::default()
        }
    }

    fn quote(name: &str, bid: f64, ask: f64) -> (String, Quote) {
        (
            name.to_string(),
            Quote {
                symbol: name.into(),
                bid,
                ask,
                ..Default::default()
            },
        )
    }

    #[test]
    fn tick_value_converts_the_profit_currency_to_the_account_currency() {
        let gold = Symbol {
            calc_mode: 4,
            ..fx("XAUUSD", "XAU", "USD", 100.0, 2)
        };
        let pairs: HashMap<String, Symbol> =
            [("USD".to_string(), fx("GBPUSD", "GBP", "USD", 100_000.0, 5))].into();
        let quotes: HashMap<String, Quote> = [quote("GBPUSD", 1.25, 1.2502)].into();
        // A GBP account: one gold tick (0.01 x 100 oz = 1 USD) is 1/1.25 GBP.
        let rate = conversion_rate("USD", "GBP", &pairs, &quotes).unwrap();
        assert!((tick_value(&gold, rate) - 0.8).abs() < 1e-12);
        // A USD account needs no pair.
        assert_eq!(
            tick_value(
                &gold,
                conversion_rate("USD", "USD", &pairs, &quotes).unwrap()
            ),
            1.0
        );
        // The forward direction prices on the ask.
        let pairs: HashMap<String, Symbol> =
            [("GBP".to_string(), fx("GBPUSD", "GBP", "USD", 100_000.0, 5))].into();
        assert_eq!(conversion_rate("GBP", "USD", &pairs, &quotes), Some(1.2502));
    }

    #[test]
    fn an_unconvertible_or_unquoted_symbol_has_no_tick_value() {
        let pairs: HashMap<String, Symbol> =
            [("JPY".to_string(), fx("GBPJPY", "GBP", "JPY", 100_000.0, 3))].into();
        assert_eq!(
            conversion_rate("JPY", "GBP", &pairs, &HashMap::new()),
            None,
            "no quote, no rate"
        );
        assert_eq!(
            conversion_rate("CHF", "GBP", &pairs, &HashMap::new()),
            None,
            "no pair, no rate"
        );
        let unknown = Symbol {
            calc_mode: 1,
            tick_value: 0.0,
            ..fx("FUT", "USD", "USD", 1.0, 2)
        };
        assert_eq!(tick_value(&unknown, 1.0), 0.0);
    }

    #[test]
    fn the_plain_pair_is_chosen_over_suffixed_ones_and_non_forex_is_ignored() {
        let mut listed = HashMap::new();
        for (name, calc) in [
            ("GBPUSD.x", 0),
            ("GBPUSD", 0),
            ("USDGBPIDX", 2),
            ("EURUSD", 0),
        ] {
            listed.insert(
                name.to_string(),
                Symbol {
                    name: name.into(),
                    calc_mode: calc,
                    ..Default::default()
                },
            );
        }
        assert_eq!(
            pair_candidates(&listed, "USD", "GBP"),
            vec!["GBPUSD".to_string(), "GBPUSD.x".to_string()]
        );
    }

    #[test]
    fn a_long_comment_loses_its_label_not_its_tag() {
        let cut = short_comment("Rickys Scalps Zones 4409#9ae1c0d2");
        assert_eq!(cut, "Rickys Scalps Zon#9ae1c0d2");
        assert!(cut.chars().count() <= MAX_COMMENT_CHARS);
        assert_eq!(short_comment("gd:e2e#abcd1234"), "gd:e2e#abcd1234");
    }

    #[test]
    fn comments_are_cut_to_what_the_server_accepts() {
        assert_eq!(
            short_comment("abcdefghijklmnopqrstuvwxyz0123")
                .chars()
                .count(),
            MAX_COMMENT_CHARS
        );
    }
}

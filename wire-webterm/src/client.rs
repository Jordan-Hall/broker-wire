//! Live web-terminal session.
//!
//! [`Client`] owns one authenticated WebSocket to an MT5-compatible web
//! gateway. It performs the two-step handshake (session authentication, then
//! account login), loads the account frame and symbol list, and then runs
//! background tasks that decode pushed frames, keep a quote cache, keep the
//! position and order book current from the server's pushes, and send
//! keep-alive heartbeats. Reads are request/answer pairs matched by command id;
//! trade submission retains the broker's answer so a caller timeout never loses
//! it. Times in decoded records are the server's clock (see
//! [`Client::timezone_shift_seconds`]); [`crate::session::Session`] converts
//! them to UTC.
//!
//! Failures are reported as [`Error`], a message-carrying error type.

use crate::crypto::{STATIC_KEY, aes_decrypt, aes_encrypt};
use crate::parse::{
    Account, BookUpdate, Candle, Deal, Order, Position, Quote, Symbol, parse_account,
    parse_book_updates, parse_candles, parse_deals, parse_orders, parse_positions, parse_quotes,
    parse_symbol_info, parse_symbols, parse_tick_stats, parse_trade_event,
};
use crate::protocol::*;
use crate::search::{DirectoryConfig, find_web_terminal, find_web_terminal_with};
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::time::Duration;
use tokio::sync::{Mutex, Notify, broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{Connector, connect_async_tls_with_config};

/// Error returned by [`Client`] operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A human-readable description of the failure. Handshake failures are
    /// prefixed with the phase, for example `web-terminal account login: ...`.
    #[error("{0}")]
    Msg(String),
}

impl From<String> for Error {
    fn from(s: String) -> Self {
        Error::Msg(s)
    }
}

struct PendingRead {
    sender: oneshot::Sender<Frame>,
    sent_at: std::time::Instant,
}

fn initial_trade_id(rng: &mut impl rand::Rng) -> u32 {
    // A fresh connection must not deterministically reuse the previous one's IDs.
    rng.gen_range(1..=0x3fff_ffff)
}

impl PendingRead {
    fn send(self, frame: Frame) {
        let _ = self.sender.send(frame);
    }
}

/// One authenticated connection to an MT5-compatible web gateway.
///
/// Cloning is cheap and every clone shares the same socket and caches. The
/// socket is closed when the last clone is dropped, or when the server closes
/// it (see [`is_closed`](Self::is_closed)). The login password is not retained
/// and the [`Debug`](std::fmt::Debug) output never includes credentials or
/// key material.
#[derive(Clone)]
pub struct Client {
    tx: mpsc::Sender<Vec<u8>>,
    pending: Arc<Mutex<HashMap<u16, PendingRead>>>,
    /// One request per command in flight: answers carry only the command, so
    /// a second would take the first one's answer.
    in_flight: Arc<Mutex<HashMap<u16, Arc<Mutex<()>>>>>,
    quotes: Arc<Mutex<HashMap<String, Quote>>>,
    symbols: Arc<Mutex<HashMap<String, Symbol>>>,
    account: Arc<Mutex<Option<Account>>>,
    /// Positions, orders and balance as the server's command-10 pushes left
    /// them, seeded once from command 4 (which only ever answers with the
    /// book as it was at login).
    book: Arc<Mutex<BookCache>>,
    trades: Arc<Mutex<TradeState>>,
    trade_changed: Arc<Notify>,
    trade_sequence: Arc<AtomicU32>,
    frames: broadcast::Sender<Frame>,
    closed: Arc<AtomicBool>,
    /// When the last quote frame arrived, in ms since the epoch.
    last_quote_ms: Arc<AtomicI64>,
    tz_shift: Arc<AtomicI64>,
    /// Every symbol id subscribed on this connection.
    subscriptions: Arc<Mutex<std::collections::BTreeSet<u32>>>,
    login: u64,
    server: String,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("login", &self.login)
            .field("server", &self.server)
            .field("closed", &self.closed.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Resolves `server` to a gateway host through the directory service
    /// configured by [`DirectoryConfig::from_env`], connects and logs in.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Msg`] if the directory is not configured or does not
    /// list the server, or if the connection, session authentication, account
    /// login, or initial account and symbol loading fails or times out (20 s
    /// per handshake step).
    pub async fn connect(login: u64, password: &str, server: &str) -> Result<Self, Error> {
        let (host, port) = find_web_terminal(server)
            .await
            .map_err(|e| phase_error("broker discovery", e))?;
        Self::dial(&host, port, login, password, server).await
    }

    /// Like [`connect`](Self::connect), but resolves the gateway host through
    /// an explicit [`DirectoryConfig`] instead of the environment.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Msg`] under the same conditions as
    /// [`connect`](Self::connect), except that no environment configuration is
    /// needed.
    pub async fn connect_with_directory(
        login: u64,
        password: &str,
        server: &str,
        directory: &DirectoryConfig,
    ) -> Result<Self, Error> {
        let (host, port) = find_web_terminal_with(server, directory)
            .await
            .map_err(|e| phase_error("broker discovery", e))?;
        Self::dial(&host, port, login, password, server).await
    }

    /// Connect through a named `host:port` rather than whichever endpoint the
    /// search picks first. Used to tell "this host refuses us" apart from
    /// "every host refuses us".
    ///
    /// `endpoint` is `host:port`; the connection uses `wss://host:port/terminal`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Msg`] if `endpoint` is not `host:port` with a numeric
    /// port, or if the connection, handshake, or initial account and symbol
    /// loading fails or times out.
    pub async fn connect_via(
        endpoint: &str,
        login: u64,
        password: &str,
        server: &str,
    ) -> Result<Self, Error> {
        let (host, port_s) = endpoint
            .rsplit_once(':')
            .ok_or_else(|| Error::Msg("bad endpoint".into()))?;
        let port: u16 = port_s.parse().map_err(|_| Error::Msg("bad port".into()))?;
        Self::dial(host, port, login, password, server).await
    }

    async fn dial(
        host: &str,
        port: u16,
        login: u64,
        password: &str,
        server: &str,
    ) -> Result<Self, Error> {
        let url = format!("wss://{host}:{port}/terminal");
        let mut req = url
            .into_client_request()
            .map_err(|e| phase_error("connection", e))?;
        let origin = format!("https://{host}:{port}");
        req.headers_mut().insert(
            "Origin",
            origin.parse().map_err(|e| phase_error("connection", e))?,
        );
        let tls = crate::tls::client_config().map_err(|e| phase_error("connection", e))?;
        let (ws, _) = connect_async_tls_with_config(req, None, false, Some(Connector::Rustls(tls)))
            .await
            .map_err(|e| phase_error("connection", e))?;
        let (mut write, mut read) = ws.split();

        let auth = aes_encrypt(&STATIC_KEY, &build_command(CMD_AUTH, &[0u8; 64]))
            .map_err(|e| phase_error("session auth", e))?;
        write
            .send(Message::Binary(pack_wire(&auth)))
            .await
            .map_err(|e| phase_error("session auth", e))?;
        let raw = wait_bin(&mut read, "session auth", Duration::from_secs(20)).await?;
        let frame = handshake_response(&raw, &STATIC_KEY, CMD_AUTH, "session auth")?;
        let session_key = frame
            .body
            .get(66..98)
            .ok_or_else(|| phase_error("session auth", "response omitted the session key"))?
            .to_vec();

        let login_pl = pack_login(login, password, server);
        let enc = aes_encrypt(&session_key, &build_command(CMD_LOGIN, &login_pl))
            .map_err(|e| phase_error("account login", e))?;
        write
            .send(Message::Binary(pack_wire(&enc)))
            .await
            .map_err(|e| phase_error("account login", e))?;
        let raw = wait_bin(&mut read, "account login", Duration::from_secs(20)).await?;
        handshake_response(&raw, &session_key, CMD_LOGIN, "account login")?;

        let (tx, mut outbound) = mpsc::channel::<Vec<u8>>(32);
        let key_w = session_key.clone();
        tokio::spawn(async move {
            while let Some(payload) = outbound.recv().await {
                let Ok(enc) = aes_encrypt(&key_w, &payload) else {
                    break;
                };
                if write.send(Message::Binary(pack_wire(&enc))).await.is_err() {
                    break;
                }
            }
            // Every client handle is gone: close the socket rather than leave
            // the server holding a session nobody will use again.
            let _ = write.close().await;
        });

        let pending: Arc<Mutex<HashMap<u16, PendingRead>>> = Arc::new(Mutex::new(HashMap::new()));
        let quotes: Arc<Mutex<HashMap<String, Quote>>> = Arc::new(Mutex::new(HashMap::new()));
        let symbols = Arc::new(Mutex::new(HashMap::new()));
        let account = Arc::new(Mutex::new(None));
        let (frames, _) = broadcast::channel::<Frame>(256);
        let frames_r = frames.clone();
        let pending_r = pending.clone();
        let quotes_r = quotes.clone();
        let symbols_r = symbols.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let closed_r = closed.clone();
        let book = Arc::new(Mutex::new(BookCache::default()));
        let trades = Arc::new(Mutex::new(TradeState::default()));
        let trades_r = trades.clone();
        let trade_changed = Arc::new(Notify::new());
        let trade_changed_r = trade_changed.clone();
        let book_r = book.clone();
        let last_quote_ms = Arc::new(AtomicI64::new(now_ms()));
        let last_quote_r = last_quote_ms.clone();
        let tz_shift = Arc::new(AtomicI64::new(0));
        let tz_r = tz_shift.clone();
        tokio::spawn(async move {
            while let Some(msg) = read.next().await {
                let msg = match msg {
                    Ok(m) => m,
                    Err(_) => break,
                };
                if matches!(msg, Message::Close(_)) {
                    break;
                }
                let Message::Binary(raw) = msg else { continue };
                if raw.len() < 8 {
                    continue;
                }
                let Ok(pt) = aes_decrypt(&session_key, &raw[8..]) else {
                    continue;
                };
                let Some(frame) = parse_response(&pt) else {
                    continue;
                };
                if matches!(frame.cmd_id, CMD_TRADE | CMD_TRADE_EVENT) {
                    trades_r.lock().await.receive(&frame);
                    trade_changed_r.notify_one();
                }
                if let Some(wait) = pending_r.lock().await.remove(&frame.cmd_id) {
                    wait.send(frame.clone());
                }
                let _ = frames_r.send(frame.clone());
                if frame.cmd_id == CMD_TRADE_UPDATES {
                    book_r.lock().await.apply(parse_book_updates(&frame.body));
                }
                if frame.cmd_id == CMD_QUOTES {
                    let items = {
                        let map = symbols_r.lock().await;
                        parse_quotes(&frame.body, &map)
                    };
                    if !items.is_empty() {
                        let mut cache = quotes_r.lock().await;
                        let mut updated = false;
                        for item in items {
                            if cache_streamed_quote(&mut cache, item) {
                                updated = true;
                            }
                        }
                        if updated {
                            last_quote_r.store(now_ms(), Ordering::Relaxed);
                        }
                    }
                }
                if frame.cmd_id == CMD_TICK_STATS {
                    // The last quote and its server time, sent even when the
                    // market is closed and nothing will stream. It only fills
                    // a gap: a streamed quote is never older.
                    let items = {
                        let map = symbols_r.lock().await;
                        parse_tick_stats(&frame.body, &map)
                    };
                    if !items.is_empty() {
                        let shift_ms = tz_r.load(Ordering::Relaxed) * 1000;
                        let mut cache = quotes_r.lock().await;
                        for mut item in items {
                            item.time_ms -= shift_ms;
                            cache.entry(item.symbol.clone()).or_insert(item);
                        }
                    }
                }
            }
            // The socket is gone. Pending requests would otherwise wait out
            // their full timeout, and a holder would keep using a dead client.
            closed_r.store(true, Ordering::Relaxed);
            pending_r.lock().await.clear();
            trade_changed_r.notify_one();
        });

        let client = Client {
            tx,
            pending,
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            quotes,
            symbols,
            account,
            book,
            trades,
            trade_changed,
            trade_sequence: Arc::new(AtomicU32::new(initial_trade_id(&mut rand::thread_rng()))),
            frames,
            closed,
            last_quote_ms,
            tz_shift,
            subscriptions: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
            login,
            server: server.to_string(),
        };
        // The heartbeat must not keep the session alive by itself: it holds
        // only a weak sender and stops once every client handle is dropped.
        let hb = client.tx.downgrade();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(3)).await;
                let Some(tx) = hb.upgrade() else { break };
                if tx.send(build_command(CMD_HEARTBEAT, &[])).await.is_err() {
                    break;
                }
            }
        });

        let frame = client
            .request(CMD_ACCOUNT, &[])
            .await
            .map_err(|e| phase_error("account catalog", e))?;
        if frame.res_code != 0 {
            return Err(phase_error(
                "account catalog",
                format!("response code {}", frame.res_code),
            ));
        }
        let acct = parse_account(&frame.body, login, server);
        client
            .tz_shift
            .store(acct.timezone_shift_seconds, Ordering::Relaxed);
        *client.account.lock().await = Some(acct);
        let frame = client
            .request(CMD_SYMBOLS, &[])
            .await
            .map_err(|e| phase_error("symbol catalog", e))?;
        if frame.res_code != 0 {
            return Err(phase_error(
                "symbol catalog",
                format!("response code {}", frame.res_code),
            ));
        }
        *client.symbols.lock().await = parse_symbols(&frame.body);
        Ok(client)
    }

    async fn send_cmd(&self, cmd: u16, payload: &[u8]) -> Result<(), Error> {
        self.tx
            .send(build_command(cmd, payload))
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Sends one command and waits for the answer carrying the same command id.
    ///
    /// Only one request per command id is in flight at a time. The wait is 20
    /// seconds.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Msg`] if the session is closed, the outgoing queue is
    /// closed, an earlier request for the same command is still unanswered
    /// (after a timeout or cancellation), the wait times out, or the connection
    /// drops before an answer arrives.
    pub async fn request(&self, cmd: u16, payload: &[u8]) -> Result<Frame, Error> {
        self.request_within(cmd, payload, Duration::from_secs(20))
            .await
    }

    async fn request_within(
        &self,
        cmd: u16,
        payload: &[u8],
        wait: Duration,
    ) -> Result<Frame, Error> {
        if self.is_closed() {
            return Err(Error::Msg("web-terminal session closed".into()));
        }
        let turn = self.in_flight.lock().await.entry(cmd).or_default().clone();
        let _turn = turn.lock().await;
        let (tx, rx) = oneshot::channel();
        let permit = self
            .tx
            .reserve()
            .await
            .map_err(|error| Error::Msg(error.to_string()))?;
        {
            let mut pending = self.pending.lock().await;
            if pending.contains_key(&cmd) {
                return Err(Error::Msg(format!(
                    "command {cmd} still awaiting its earlier answer"
                )));
            }
            pending.insert(
                cmd,
                PendingRead {
                    sender: tx,
                    sent_at: std::time::Instant::now(),
                },
            );
            permit.send(build_command(cmd, payload));
        }
        let answer = tokio::time::timeout(wait, rx).await;
        // Keep the slot after timeout or caller cancellation. Command-only
        // answers cannot be assigned safely to another request until the old
        // answer has been consumed by the reader.
        Ok(answer
            .map_err(|_| "timeout".to_string())?
            .map_err(|_| "cancelled".to_string())?)
    }

    /// Every frame the server sends from now on, answers and pushes alike.
    /// A receiver that falls behind loses the oldest frames, not the session.
    pub fn frames(&self) -> broadcast::Receiver<Frame> {
        self.frames.subscribe()
    }

    /// How long since the server last updated the quote cache (or, before any
    /// quote, since the connection was established).
    pub fn quote_silence(&self) -> Duration {
        Duration::from_millis((now_ms() - self.last_quote_ms.load(Ordering::Relaxed)).max(0) as u64)
    }

    /// Age of the oldest command-only answer still outstanding. The session
    /// may redial a stuck read, but must never reuse its old correlation slot.
    pub(crate) async fn request_silence(&self) -> Duration {
        self.pending
            .lock()
            .await
            .values()
            .map(|pending| pending.sent_at.elapsed())
            .max()
            .unwrap_or_default()
    }

    /// True once the socket has closed or failed. A closed client never
    /// recovers; dial a new one.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// Seconds the server clock runs ahead of UTC, from the account frame.
    pub fn timezone_shift_seconds(&self) -> i64 {
        self.tz_shift.load(Ordering::Relaxed)
    }

    /// Read the full specification of `names` and keep it in the symbol
    /// cache. Names the server does not list are skipped.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] under the conditions of [`request`](Self::request).
    pub async fn symbol_info(&self, names: &[String]) -> Result<Vec<Symbol>, Error> {
        let ids: Vec<u32> = {
            let map = self.symbols.lock().await;
            names
                .iter()
                .filter_map(|n| map.get(n).map(|s| s.id))
                .collect()
        };
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let mut payload = Vec::from((ids.len() as u32).to_le_bytes());
        for id in &ids {
            payload.extend_from_slice(&id.to_le_bytes());
        }
        let infos = parse_symbol_info(&self.request(CMD_SYMBOL_INFO, &payload).await?.body);
        let mut map = self.symbols.lock().await;
        for s in &infos {
            map.insert(s.name.clone(), s.clone());
        }
        Ok(infos)
    }

    /// Requests the account frame again and returns it.
    ///
    /// The cached account and the server time-zone shift are updated.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] under the conditions of [`request`](Self::request).
    pub async fn account(&self) -> Result<Account, Error> {
        let frame = self.request(CMD_ACCOUNT, &[]).await?;
        let acct = parse_account(&frame.body, self.login, &self.server);
        self.tz_shift
            .store(acct.timezone_shift_seconds, Ordering::Relaxed);
        *self.account.lock().await = Some(acct.clone());
        Ok(acct)
    }

    /// The account as last read, without contacting the server.
    pub async fn cached_account(&self) -> Option<Account> {
        self.account.lock().await.clone()
    }

    /// A copy of the symbol cache, keyed by name. Entries gain their full
    /// specification once read with [`symbol_info`](Self::symbol_info).
    pub async fn symbols(&self) -> HashMap<String, Symbol> {
        self.symbols.lock().await.clone()
    }

    /// Add `names` to this connection's quote subscription. The request
    /// carries every symbol subscribed so far: asking for one new symbol
    /// alone stopped the quotes of all the others.
    ///
    /// Names not in the symbol cache are ignored; if none are known nothing is
    /// sent.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the outgoing queue is closed.
    pub async fn subscribe(&self, names: &[String]) -> Result<(), Error> {
        let map = self.symbols.lock().await.clone();
        let ids: Vec<u32> = names
            .iter()
            .filter_map(|n| map.get(n).map(|s| s.id))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let all: Vec<u32> = {
            let mut set = self.subscriptions.lock().await;
            set.extend(ids);
            set.iter().copied().collect()
        };
        self.send_cmd(CMD_SUBSCRIBE, &subscription_payload(&all))
            .await
    }

    /// The latest cached quote for `symbol`, if one has arrived.
    pub async fn quote(&self, symbol: &str) -> Option<Quote> {
        self.quotes.lock().await.get(symbol).cloned()
    }

    /// Subscribes to `symbol` and waits up to about 8 seconds for its first
    /// quote.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the subscription cannot be sent or no quote arrives
    /// in time.
    pub async fn wait_quote(&self, symbol: &str) -> Result<Quote, Error> {
        self.subscribe(&[symbol.to_string()]).await?;
        for _ in 0..40 {
            if let Some(q) = self.quote(symbol).await {
                return Ok(q);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Err(Error::Msg(format!("no quote for {symbol}")))
    }

    /// Open positions. The first call reads the login book; afterwards the book
    /// is kept current from the server's pushes. Times are the server clock.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the first read fails (see [`request`](Self::request)).
    pub async fn positions(&self) -> Result<Vec<Position>, Error> {
        Ok(self.book().await?.positions.values().cloned().collect())
    }

    /// Pending orders, from the same book as [`positions`](Self::positions).
    /// Times are the server clock.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the first read fails (see [`request`](Self::request)).
    pub async fn orders(&self) -> Result<Vec<Order>, Error> {
        Ok(self.book().await?.orders.values().cloned().collect())
    }

    /// Balance and credit from the latest deal the server pushed, if any
    /// since login: the account frame keeps its login-time balance.
    pub async fn pushed_balance(&self) -> Option<(f64, f64)> {
        self.book
            .lock()
            .await
            .current
            .as_ref()
            .and_then(|b| b.balance)
    }

    async fn book(&self) -> Result<Book, Error> {
        if let Some(b) = self.book.lock().await.current.as_ref() {
            return Ok(b.clone());
        }
        let body = self.request(CMD_POSITIONS, &[]).await?.body;
        let seeded = Book {
            positions: parse_positions(&body)
                .into_iter()
                .map(|p| (p.ticket, p))
                .collect(),
            orders: parse_orders(&body)
                .into_iter()
                .map(|o| (o.ticket, o))
                .collect(),
            balance: None,
        };
        let mut slot = self.book.lock().await;
        Ok(slot.seed(seeded).clone())
    }

    /// Deals executed between `from` and `to`, in server-clock seconds.
    ///
    /// The wait for the reply is 60 seconds.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] under the conditions of [`request`](Self::request).
    pub async fn deals(&self, from: u32, to: u32) -> Result<Vec<Deal>, Error> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&from.to_le_bytes());
        payload.extend_from_slice(&to.to_le_bytes());
        // The server takes 5-20 s to answer a month of history.
        Ok(parse_deals(
            &self
                .request_within(CMD_DEALS, &payload, Duration::from_secs(60))
                .await?
                .body,
        ))
    }

    /// The most recent `count` candles of timeframe `tf` (`"M1"`, `"M5"`,
    /// `"M15"`, `"M30"`, `"H1"`, `"H4"`, `"D1"`; others are treated as `"M5"`).
    ///
    /// The window ends at the local clock's current Unix time without applying
    /// the server's UTC offset, and is `count + 10` bars long; the reply may
    /// hold more or fewer bars.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] under the conditions of [`request`](Self::request).
    pub async fn candles(
        &self,
        symbol: &str,
        tf: &str,
        count: usize,
    ) -> Result<Vec<Candle>, Error> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i32)
            .unwrap_or(0);
        let sec = match tf {
            "M1" => 60,
            "M5" => 300,
            "M15" => 900,
            "M30" => 1800,
            "H1" => 3600,
            "H4" => 14400,
            "D1" => 86400,
            _ => 300,
        };
        let from = now - ((count as i32 + 10) * sec);
        self.candles_between(symbol, tf, from as i64, now as i64)
            .await
    }

    /// Candles the server holds between `from` and `to` (seconds).
    ///
    /// Both times are server-clock seconds and are clamped to `0..=i32::MAX`.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] under the conditions of [`request`](Self::request).
    pub async fn candles_between(
        &self,
        symbol: &str,
        tf: &str,
        from: i64,
        to: i64,
    ) -> Result<Vec<Candle>, Error> {
        let clamp = |t: i64| t.clamp(0, i32::MAX as i64) as i32;
        Ok(parse_candles(
            &self
                .request(
                    CMD_RATES,
                    &pack_rates_req(symbol, tf, clamp(from), clamp(to)),
                )
                .await?
                .body,
        ))
    }

    /// Send once and retain the correlated broker answer after a timeout or
    /// cancellation. Only a terminal receipt admits another mutation.
    ///
    /// `op` is a trade operation built by [`pack_op`]; its first four bytes are
    /// the request id. Sending the identical `op` again does not transmit it
    /// twice but returns the recorded result. On success the tuple is
    /// `(retcode, deal, order, price)`, with zero for ids and price the broker
    /// did not report.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Msg`] if `op` is shorter than four bytes, the request
    /// id was already used for a different operation, a previous trade has no
    /// broker result yet, the session is closed, or no result arrives within 25
    /// seconds.
    pub async fn send_op(&self, op: &[u8]) -> Result<(u32, i64, i64, f64), Error> {
        self.send_op_within(op, Duration::from_secs(25)).await
    }

    async fn send_op_within(
        &self,
        op: &[u8],
        wait: Duration,
    ) -> Result<(u32, i64, i64, f64), Error> {
        let fresh = self.submit_op(op).await?;
        let id = u32::from_le_bytes(op[..4].try_into().unwrap());
        if !fresh {
            return self
                .trade_receipt(id)
                .await
                .map(TradeReply::tuple)
                .ok_or_else(|| Error::Msg("trade still awaiting its broker result".into()));
        }
        self.wait_trade(id, wait).await
    }

    /// Reserve capacity before registering the request, then enqueue without
    /// another await. Cancellation cannot create a phantom unsent mutation.
    pub(crate) async fn submit_op(&self, op: &[u8]) -> Result<bool, Error> {
        let id = u32::from_le_bytes(
            op.get(..4)
                .ok_or_else(|| Error::Msg("short trade request".into()))?
                .try_into()
                .unwrap(),
        );
        let permit = self
            .tx
            .reserve()
            .await
            .map_err(|error| Error::Msg(error.to_string()))?;
        let mut trades = self.trades.lock().await;
        if let Some(existing) = trades.records.get(&id) {
            if existing.op != op {
                return Err(Error::Msg(
                    "trade request id already used for another command".into(),
                ));
            }
            return Ok(false);
        }
        if trades.active.is_some() {
            return Err(Error::Msg(
                "previous trade still awaiting its broker result".into(),
            ));
        }
        if self.is_closed() {
            return Err(Error::Msg("web-terminal session closed".into()));
        }
        trades.records.insert(
            id,
            TradeRecord {
                op: op.to_vec(),
                result: None,
                acknowledged: false,
                externally_settled: false,
            },
        );
        trades.active = Some(id);
        permit.send(build_command(CMD_TRADE, op));
        Ok(true)
    }

    pub(crate) async fn wait_trade(
        &self,
        id: u32,
        wait: Duration,
    ) -> Result<(u32, i64, i64, f64), Error> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let changed = self.trade_changed.notified();
            if let Some(receipt) = self.trade_receipt(id).await {
                return Ok(receipt.tuple());
            }
            if self.is_closed() {
                return Err(Error::Msg(
                    "web-terminal session closed; trade outcome unknown".into(),
                ));
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                return Err(Error::Msg("timeout".into()));
            }
        }
    }

    pub(crate) async fn next_trade_id(&self) -> Result<u32, Error> {
        loop {
            let mut current = self.trade_sequence.load(Ordering::Relaxed);
            let id = loop {
                let next = current.checked_add(1).ok_or_else(|| {
                    Error::Msg("trade request id space exhausted; reconnect required".into())
                })?;
                match self.trade_sequence.compare_exchange_weak(
                    current,
                    next,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(prev) => break prev,
                    Err(observed) => current = observed,
                }
            };
            if !self.trades.lock().await.records.contains_key(&id) {
                return Ok(id);
            }
        }
    }

    pub(crate) async fn settle_trade(&self, id: u32) {
        let mut trades = self.trades.lock().await;
        if let Some(record) = trades.records.get_mut(&id) {
            record.externally_settled = true;
            // The old ACK has no request id. Keep its slot until consumed.
            if record.acknowledged && trades.active == Some(id) {
                trades.active = None;
            }
        }
    }

    pub(crate) async fn trade_receipt(&self, id: u32) -> Option<TradeReply> {
        self.trades
            .lock()
            .await
            .records
            .get(&id)
            .and_then(|r| r.result)
            .filter(|r| r.terminal())
    }

    /// The cached symbol named `name`, if the server lists it. Resolves without
    /// contacting the server.
    pub fn symbol(&self, name: &str) -> impl std::future::Future<Output = Option<Symbol>> + Send {
        let symbols = self.symbols.clone();
        let name = name.to_string();
        async move { symbols.lock().await.get(&name).cloned() }
    }
}

fn phase_error(phase: &str, error: impl std::fmt::Display) -> Error {
    Error::Msg(format!("web-terminal {phase}: {error}"))
}

fn handshake_response(raw: &[u8], key: &[u8], command: u16, phase: &str) -> Result<Frame, Error> {
    crate::wire_session::handshake_frame(raw, key, command)
        .map_err(|error| phase_error(phase, error))
}

async fn wait_bin<S>(read: &mut S, phase: &str, wait: Duration) -> Result<Vec<u8>, Error>
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let msg = tokio::time::timeout_at(deadline, read.next())
            .await
            .map_err(|_| phase_error(phase, "timeout waiting for binary response"))?
            .ok_or_else(|| phase_error(phase, "connection closed before response"))?
            .map_err(|error| phase_error(phase, error))?;
        match msg {
            Message::Binary(bytes) => return Ok(bytes),
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Close(_) => {
                return Err(phase_error(phase, "connection closed before response"));
            }
            Message::Text(_) => return Err(phase_error(phase, "unexpected text frame")),
            _ => return Err(phase_error(phase, "unexpected websocket frame")),
        }
    }
}

/// A subscription request: u32 count, then that many u32 symbol ids.
fn subscription_payload(ids: &[u32]) -> Vec<u8> {
    let mut payload = Vec::from((ids.len() as u32).to_le_bytes());
    for id in ids {
        payload.extend_from_slice(&id.to_le_bytes());
    }
    payload
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    pub(crate) fn client() -> (Client, mpsc::Receiver<Vec<u8>>) {
        client_with_execution(2)
    }

    pub(crate) fn client_with_execution(execution_mode: u32) -> (Client, mpsc::Receiver<Vec<u8>>) {
        let (tx, outbound) = mpsc::channel(32);
        let (frames, _) = broadcast::channel(256);
        let symbol = Symbol {
            name: "XAUUSD".into(),
            id: 1,
            digits: 2,
            full: true,
            execution_mode,
            filling_flags: 2,
            contract_size: 100.0,
            tick_size: 0.01,
            profit_currency: "USD".into(),
            ..Default::default()
        };
        let quote = Quote {
            symbol: symbol.name.clone(),
            symbol_id: 1,
            bid: 2000.0,
            ask: 2001.0,
            time_ms: 1,
        };
        (
            Client {
                tx,
                pending: Default::default(),
                in_flight: Default::default(),
                quotes: Arc::new(Mutex::new(HashMap::from([(symbol.name.clone(), quote)]))),
                symbols: Arc::new(Mutex::new(HashMap::from([(symbol.name.clone(), symbol)]))),
                account: Arc::new(Mutex::new(Some(Account {
                    login: 7,
                    balance: 1000.0,
                    equity: 1000.0,
                    currency: "USD".into(),
                    server: "Example-Demo".into(),
                    ..Default::default()
                }))),
                book: Default::default(),
                trades: Default::default(),
                trade_changed: Arc::new(Notify::new()),
                trade_sequence: Arc::new(AtomicU32::new(1)),
                frames,
                closed: Arc::new(AtomicBool::new(false)),
                last_quote_ms: Arc::new(AtomicI64::new(now_ms())),
                tz_shift: Arc::new(AtomicI64::new(0)),
                subscriptions: Default::default(),
                login: 7,
                server: "Example-Demo".into(),
            },
            outbound,
        )
    }

    pub(crate) fn frame(command: u16, body: Vec<u8>) -> Frame {
        Frame {
            tag: 0,
            cmd_id: command,
            res_code: 0,
            body,
        }
    }

    pub(crate) async fn receive(client: &Client, frame: Frame) {
        if matches!(frame.cmd_id, CMD_TRADE | CMD_TRADE_EVENT) {
            client.trades.lock().await.receive(&frame);
            client.trade_changed.notify_one();
        }
        if frame.cmd_id == CMD_TRADE_UPDATES {
            client
                .book
                .lock()
                .await
                .apply(parse_book_updates(&frame.body));
        }
        if let Some(waiter) = client.pending.lock().await.remove(&frame.cmd_id) {
            waiter.send(frame);
        }
    }

    pub(crate) fn event(id: u32, code: u32, order: i64, deal: i64) -> Frame {
        let mut body = vec![0; 4 + OP_SIZE + 36];
        body[4..8].copy_from_slice(&id.to_le_bytes());
        let result = 4 + OP_SIZE;
        body[result..result + 4].copy_from_slice(&code.to_le_bytes());
        body[result + 4..result + 12].copy_from_slice(&deal.to_le_bytes());
        body[result + 12..result + 20].copy_from_slice(&order.to_le_bytes());
        body[result + 28..result + 36].copy_from_slice(&2001.0f64.to_le_bytes());
        frame(CMD_TRADE_EVENT, body)
    }

    pub(crate) fn deal_push(balance: f64, closed_ticket: i64) -> Frame {
        let mut body = [2u32.to_le_bytes(), 0u32.to_le_bytes(), 0u32.to_le_bytes()].concat();
        body.extend(vec![0; crate::parse::DEAL_REC_SIZE]);
        let mut position = vec![0; crate::parse::pos_size()];
        position[..8].copy_from_slice(&closed_ticket.to_le_bytes());
        body.extend(position);
        body.extend(balance.to_le_bytes());
        body.extend(vec![0; 32]);
        body.extend(0u32.to_le_bytes());
        body.extend(0u32.to_le_bytes());
        frame(CMD_TRADE_UPDATES, body)
    }

    pub(crate) fn login_book() -> Vec<u8> {
        let mut position = vec![0; crate::parse::pos_size()];
        position[..8].copy_from_slice(&7i64.to_le_bytes());
        position[24..88].copy_from_slice(&utf16_le("XAUUSD", 64));
        position[92..100].copy_from_slice(&2001.0f64.to_le_bytes());
        position[124..132].copy_from_slice(&2_000_000u64.to_le_bytes());
        let mut order = vec![0; ORDER_REC_SIZE];
        order[..8].copy_from_slice(&42i64.to_le_bytes());
        order[72..136].copy_from_slice(&utf16_le("XAUUSD", 64));
        order[148..152].copy_from_slice(&2u32.to_le_bytes());
        order[164..172].copy_from_slice(&1900.0f64.to_le_bytes());
        order[212..220].copy_from_slice(&1_000_000u64.to_le_bytes());
        [
            1u32.to_le_bytes().as_slice(),
            &position,
            1u32.to_le_bytes().as_slice(),
            &order,
        ]
        .concat()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    fn op(id: u32) -> Vec<u8> {
        pack_op(
            "XAUUSD",
            id,
            TRADE_MARKET,
            0.01,
            2,
            TYPE_BUY,
            2001.0,
            0.0,
            0.0,
            0,
            FILL_FOK,
            "test",
            0,
            0.0,
            30,
        )
    }

    #[test]
    fn short_and_malformed_login_frames_are_errors_instead_of_panics() {
        for size in 0..24 {
            let error = handshake_response(&vec![0; size], &STATIC_KEY, CMD_LOGIN, "account login")
                .unwrap_err();
            assert!(error.to_string().starts_with("web-terminal account login:"));
        }
        for size in 0..5 {
            let encrypted = aes_encrypt(&STATIC_KEY, &vec![0; size]).unwrap();
            let error = handshake_response(
                &pack_wire(&encrypted),
                &STATIC_KEY,
                CMD_LOGIN,
                "account login",
            )
            .unwrap_err();
            assert!(error.to_string().contains("malformed response header"));
        }
    }

    #[test]
    fn handshake_response_checks_command_and_reports_the_current_phase() {
        let response = |command: u16, code: u8| {
            let mut plaintext = vec![0, 0];
            plaintext.extend(command.to_le_bytes());
            plaintext.push(code);
            pack_wire(&aes_encrypt(&STATIC_KEY, &plaintext).unwrap())
        };
        assert!(
            handshake_response(
                &response(CMD_LOGIN, 0),
                &STATIC_KEY,
                CMD_LOGIN,
                "account login"
            )
            .is_ok()
        );
        let error = handshake_response(
            &response(CMD_AUTH, 0),
            &STATIC_KEY,
            CMD_LOGIN,
            "account login",
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("account login: unexpected command")
        );
        let error = handshake_response(
            &response(CMD_AUTH, 11),
            &STATIC_KEY,
            CMD_AUTH,
            "session auth",
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "web-terminal session auth: response code 11"
        );
    }

    #[tokio::test]
    async fn handshake_wait_identifies_timeout_phase_and_ignores_control_frames() {
        for phase in ["session auth", "account login"] {
            let mut pending = futures_util::stream::pending();
            let error = wait_bin(&mut pending, phase, Duration::from_millis(1))
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("web-terminal {phase}: timeout waiting for binary response")
            );
        }
        let mut frames = futures_util::stream::iter(vec![
            Ok(Message::Ping(vec![])),
            Ok(Message::Pong(vec![])),
            Ok(Message::Binary(vec![1, 2, 3])),
        ]);
        assert_eq!(
            wait_bin(&mut frames, "account login", Duration::from_secs(1))
                .await
                .unwrap(),
            vec![1, 2, 3]
        );
        let mut frames = futures_util::stream::iter(vec![Ok(Message::Text(
            "do not log response contents".into(),
        ))]);
        assert_eq!(
            wait_bin(&mut frames, "account login", Duration::from_secs(1))
                .await
                .unwrap_err()
                .to_string(),
            "web-terminal account login: unexpected text frame"
        );
    }

    #[tokio::test]
    async fn replayed_result_with_reused_id_cannot_confirm_a_different_web_request() {
        let (c, mut wire) = client();
        let id = c.next_trade_id().await.unwrap();
        assert_eq!(id, 1);
        let current = op(id);
        let mut old = current.clone();
        old[164..228].copy_from_slice(&utf16_le("old mutation", 64));
        let mut replay = event(id, 10009, 9001, 9002);
        replay.body[4..4 + OP_SIZE].copy_from_slice(&old);
        receive(&c, replay.clone()).await;
        assert!(
            c.trade_receipt(id).await.is_none(),
            "unmatched replay must not create a receipt"
        );
        c.submit_op(&current).await.unwrap();
        wire.recv().await.unwrap();
        receive(&c, replay).await;
        assert!(
            c.trade_receipt(id).await.is_none(),
            "old echoed command was accepted as the new request's receipt"
        );
        let mut matching = event(id, 10009, 8001, 8002);
        matching.body[4..4 + OP_SIZE].copy_from_slice(&current);
        receive(&c, matching).await;
        let receipt = c.trade_receipt(id).await.unwrap();
        assert_eq!((receipt.order, receipt.deal), (8001, 8002));
    }

    #[test]
    fn fresh_connection_ids_are_nonzero_bounded_and_do_not_restart_at_one() {
        use rand::SeedableRng;
        let mut rng = rand::rngs::StdRng::seed_from_u64(20260929);
        let first = initial_trade_id(&mut rng);
        let second = initial_trade_id(&mut rng);
        assert!((1..=0x3fff_ffff).contains(&first));
        assert!((1..=0x3fff_ffff).contains(&second));
        assert_ne!(first, 1);
        assert_ne!(first, second);
    }

    #[tokio::test]
    async fn populated_echo_identity_mismatches_leave_request_pending() {
        let (c, mut wire) = client();
        let current = op(1);
        c.submit_op(&current).await.unwrap();
        wire.recv().await.unwrap();
        receive(&c, frame(CMD_TRADE, 0u32.to_le_bytes().to_vec())).await;
        for range in [4..8, 8..72, 92..96, 164..228] {
            let mut replay = event(1, 10009, 9001, 9002);
            replay.body[4..4 + OP_SIZE].copy_from_slice(&current);
            replay.body[4 + range.start] ^= 0x7f;
            receive(&c, replay).await;
            assert!(
                c.trade_receipt(1).await.is_none(),
                "accepted mismatched field at {}",
                range.start
            );
            assert!(c.submit_op(&op(2)).await.is_err());
        }
        // Omitted echo fields and a final result without a ticket still work.
        receive(&c, event(1, 10002, 7001, 0)).await;
        assert!(c.trade_receipt(1).await.is_none());
        assert!(c.submit_op(&op(2)).await.is_err());
        receive(&c, event(1, 10009, 0, 7002)).await;
        let receipt = c.trade_receipt(1).await.unwrap();
        assert_eq!((receipt.order, receipt.deal), (7001, 7002));
        c.submit_op(&op(2)).await.unwrap();
    }

    #[tokio::test]
    async fn a_new_order_echo_carrying_its_server_ticket_settles_the_request() {
        // Observed on a demo broker server: the echo's order field holds
        // the new ticket, which the request could not know.
        let (c, mut wire) = client();
        let current = op(1);
        c.submit_op(&current).await.unwrap();
        wire.recv().await.unwrap();
        receive(&c, frame(CMD_TRADE, 0u32.to_le_bytes().to_vec())).await;
        let mut done = event(1, 10009, 2108222663, 0);
        done.body[4..4 + OP_SIZE].copy_from_slice(&current);
        done.body[4 + 84..4 + 92].copy_from_slice(&2108222663i64.to_le_bytes());
        receive(&c, done).await;
        let receipt = c.trade_receipt(1).await.expect("the result was ignored");
        assert_eq!((receipt.retcode, receipt.order), (10009, 2108222663));
        // A modify names its order; an echo for another ticket is not its result.
        let (c, mut wire) = client();
        let mut modify = op(2);
        modify[84..92].copy_from_slice(&555i64.to_le_bytes());
        c.submit_op(&modify).await.unwrap();
        wire.recv().await.unwrap();
        let mut other = event(2, 10009, 777, 0);
        other.body[4..4 + OP_SIZE].copy_from_slice(&modify);
        other.body[4 + 84..4 + 92].copy_from_slice(&777i64.to_le_bytes());
        receive(&c, other).await;
        assert!(c.trade_receipt(2).await.is_none());
    }

    #[test]
    fn a_subscription_names_every_symbol_in_it() {
        let p = subscription_payload(&[1, 96, 101]);
        assert_eq!(p.len(), 16);
        assert_eq!(u32::from_le_bytes(p[..4].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(p[12..16].try_into().unwrap()), 101);
    }

    #[tokio::test]
    async fn late_receipt_survives_timeout_and_blocks_duplicate_or_new_mutations() {
        let (client, mut wire) = client();
        let sending = client.clone();
        let task = tokio::spawn(async move {
            sending
                .send_op_within(&op(1), Duration::from_millis(10))
                .await
        });
        let first = wire.recv().await.unwrap();
        assert_eq!(&first[4..8], &1u32.to_le_bytes());
        receive(&client, frame(CMD_TRADE, 0u32.to_le_bytes().to_vec())).await;
        assert!(
            task.await
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("timeout")
        );
        assert!(client.send_op(&op(1)).await.is_err());
        assert!(client.send_op(&op(2)).await.is_err());
        assert!(wire.try_recv().is_err());
        receive(&client, event(999, 10009, 99, 100)).await;
        receive(&client, event(1, 10012, 0, 0)).await;
        assert!(client.trade_receipt(1).await.is_none());
        receive(&client, event(1, 10002, 42, 0)).await;
        assert!(client.trade_receipt(1).await.is_none());
        receive(&client, event(1, 10009, 0, 91)).await;
        assert_eq!(
            client.send_op(&op(1)).await.unwrap(),
            (10009, 91, 42, 2001.0)
        );
        assert!(
            wire.try_recv().is_err(),
            "reusing the id must not transmit twice"
        );
        let sending = client.clone();
        let task = tokio::spawn(async move { sending.send_op(&op(2)).await });
        wire.recv().await.unwrap();
        task.abort();
        let _ = task.await;
        assert!(
            client.send_op(&op(3)).await.is_err(),
            "caller cancellation must retain the reservation"
        );
        receive(&client, frame(CMD_TRADE, 0u32.to_le_bytes().to_vec())).await;
        receive(&client, event(2, 10011, 0, 0)).await;
        assert_eq!(client.trade_receipt(2).await.unwrap().retcode, 10011);
    }

    #[tokio::test]
    async fn terminal_result_before_ack_keeps_the_old_ack_slot() {
        let (client, mut wire) = client();
        let sending = client.clone();
        let task = tokio::spawn(async move { sending.send_op(&op(1)).await });
        wire.recv().await.unwrap();
        receive(&client, event(1, 10009, 42, 91)).await;
        assert_eq!(task.await.unwrap().unwrap().0, 10009);
        assert!(client.send_op(&op(2)).await.is_err());
        receive(&client, frame(CMD_TRADE, 0u32.to_le_bytes().to_vec())).await;
        assert!(client.trades.lock().await.active.is_none());
        assert!(wire.try_recv().is_err());
    }

    #[tokio::test]
    async fn externally_settled_trade_retains_its_late_ack_tombstone() {
        let (client, mut wire) = client();
        let sending = client.clone();
        let task = tokio::spawn(async move { sending.send_op(&op(1)).await });
        wire.recv().await.unwrap();
        task.abort();
        let _ = task.await;
        client.settle_trade(1).await;
        assert!(client.send_op(&op(2)).await.is_err());
        receive(&client, frame(CMD_TRADE, 0u32.to_le_bytes().to_vec())).await;
        assert!(client.trades.lock().await.active.is_none());
    }

    #[tokio::test]
    async fn timed_out_and_cancelled_reads_do_not_steal_the_next_history_answer() {
        let (client, mut wire) = client();
        let sending = client.clone();
        let task = tokio::spawn(async move {
            sending
                .request_within(CMD_DEALS, &[1], Duration::from_millis(10))
                .await
        });
        wire.recv().await.unwrap();
        assert!(task.await.unwrap().is_err());
        assert!(client.request(CMD_DEALS, &[2]).await.is_err());
        assert!(wire.try_recv().is_err());
        receive(&client, frame(CMD_DEALS, vec![1])).await;
        let sending = client.clone();
        let task = tokio::spawn(async move { sending.request(CMD_DEALS, &[2]).await });
        wire.recv().await.unwrap();
        task.abort();
        let _ = task.await;
        assert!(client.request(CMD_DEALS, &[3]).await.is_err());
        receive(&client, frame(CMD_DEALS, vec![2])).await;
        let sending = client.clone();
        let task = tokio::spawn(async move { sending.request(CMD_DEALS, &[3]).await });
        wire.recv().await.unwrap();
        receive(&client, frame(CMD_DEALS, vec![3])).await;
        assert_eq!(task.await.unwrap().unwrap().body, vec![3]);
    }

    #[test]
    fn pushes_before_login_book_seed_preserve_closes_orders_and_balance() {
        let body = login_book();
        let seeded = Book {
            positions: parse_positions(&body)
                .into_iter()
                .map(|p| (p.ticket, p))
                .collect(),
            orders: parse_orders(&body)
                .into_iter()
                .map(|o| (o.ticket, o))
                .collect(),
            balance: None,
        };
        let mut cache = BookCache::default();
        cache.apply(vec![
            BookUpdate::Position(Position {
                ticket: 7,
                volume: 0.0,
                ..Default::default()
            }),
            BookUpdate::Order {
                order: Order {
                    ticket: 42,
                    ..Default::default()
                },
                removed: true,
            },
            BookUpdate::Balance {
                balance: 1234.56,
                credit: 12.0,
            },
        ]);
        let book = cache.seed(seeded.clone());
        assert!(book.positions.is_empty());
        assert!(book.orders.is_empty());
        assert_eq!(book.balance, Some((1234.56, 12.0)));
        assert!(
            cache.seed(seeded).positions.is_empty(),
            "re-reading the login snapshot must not revive a closed position"
        );
    }
    #[tokio::test]
    async fn cancellation_before_queue_capacity_does_not_register_a_trade() {
        let (client, mut wire) = client();
        for _ in 0..32 {
            client.tx.send(vec![]).await.unwrap();
        }
        let sending = client.clone();
        let task = tokio::spawn(async move { sending.send_op(&op(1)).await });
        tokio::task::yield_now().await;
        task.abort();
        let _ = task.await;
        assert!(client.trades.lock().await.records.is_empty());
        while wire.try_recv().is_ok() {}
        assert!(client.trades.lock().await.active.is_none());
    }

    #[test]
    fn only_a_valid_new_quote_resets_stream_silence() {
        let mut cache = HashMap::new();
        let first = Quote {
            symbol: "XAUUSD".into(),
            bid: 2000.0,
            ask: 2001.0,
            time_ms: 100,
            ..Default::default()
        };
        assert!(cache_streamed_quote(&mut cache, first.clone()));
        assert!(
            !cache_streamed_quote(&mut cache, first.clone()),
            "cached replay must not hide a frozen stream"
        );
        assert!(!cache_streamed_quote(
            &mut cache,
            Quote {
                time_ms: 90,
                bid: 1990.0,
                ..first.clone()
            }
        ));
        assert!(!cache_streamed_quote(
            &mut cache,
            Quote {
                time_ms: 110,
                ask: f64::NAN,
                ..first.clone()
            }
        ));
        assert!(cache_streamed_quote(
            &mut cache,
            Quote {
                time_ms: 110,
                bid: 2000.5,
                ask: 0.0,
                ..first
            }
        ));
        let actual = &cache["XAUUSD"];
        assert_eq!(
            (actual.time_ms, actual.bid, actual.ask),
            (110, 2000.5, 2001.0)
        );
    }
}

fn cache_streamed_quote(cache: &mut HashMap<String, Quote>, mut quote: Quote) -> bool {
    if let Some(previous) = cache.get(&quote.symbol) {
        if quote.time_ms < previous.time_ms {
            return false;
        }
        // One-sided ticks carry zero for the unchanged side.
        if quote.bid <= 0.0 {
            quote.bid = previous.bid;
        }
        if quote.ask <= 0.0 {
            quote.ask = previous.ask;
        }
        if quote.time_ms == previous.time_ms
            && quote.bid == previous.bid
            && quote.ask == previous.ask
        {
            return false;
        }
    }
    if !quote.bid.is_finite() || !quote.ask.is_finite() || quote.bid <= 0.0 || quote.ask <= 0.0 {
        return false;
    }
    cache.insert(quote.symbol.clone(), quote);
    true
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default)]
struct Book {
    positions: std::collections::BTreeMap<i64, Position>,
    orders: std::collections::BTreeMap<i64, Order>,
    balance: Option<(f64, f64)>,
}

impl Book {
    fn apply(&mut self, updates: Vec<BookUpdate>) {
        for u in updates {
            match u {
                BookUpdate::Order {
                    order,
                    removed: true,
                } => {
                    self.orders.remove(&order.ticket);
                }
                BookUpdate::Order {
                    order,
                    removed: false,
                } => {
                    self.orders.insert(order.ticket, order);
                }
                BookUpdate::Position(p) if p.volume <= 0.0 => {
                    self.positions.remove(&p.ticket);
                }
                BookUpdate::Position(p) => {
                    self.positions.insert(p.ticket, p);
                }
                BookUpdate::Balance { balance, credit } => self.balance = Some((balance, credit)),
            }
        }
    }
}

/// Updates can precede the login book's first read. Apply them after seeding;
/// otherwise a closed position may be resurrected from the login snapshot.
#[derive(Default)]
struct BookCache {
    current: Option<Book>,
    before_seed: Vec<BookUpdate>,
}

impl BookCache {
    fn apply(&mut self, updates: Vec<BookUpdate>) {
        match self.current.as_mut() {
            Some(book) => book.apply(updates),
            None => self.before_seed.extend(updates),
        }
    }

    fn seed(&mut self, mut book: Book) -> &Book {
        if self.current.is_none() {
            book.apply(std::mem::take(&mut self.before_seed));
            self.current = Some(book);
        }
        self.current.as_ref().unwrap()
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TradeReply {
    pub retcode: u32,
    pub deal: i64,
    pub order: i64,
    pub price: f64,
}

impl TradeReply {
    fn terminal(self) -> bool {
        // Dealer progress, a locked request and a broker timeout do not prove
        // rejection. A later command-19 result can still settle the request.
        !matches!(self.retcode, 0 | 10001 | 10002 | 10003 | 10012 | 10028)
    }

    fn tuple(self) -> (u32, i64, i64, f64) {
        (self.retcode, self.deal, self.order, self.price)
    }
}

struct TradeRecord {
    op: Vec<u8>,
    result: Option<TradeReply>,
    acknowledged: bool,
    externally_settled: bool,
}

impl TradeRecord {
    fn matches_echo(&self, body: &[u8]) -> bool {
        let Some(echo) = body.get(4..4 + OP_SIZE) else {
            return false;
        };
        // Command 19 carries the original operation before its result. Some
        // updates omit its fields; only reject a populated identity mismatch.
        // The server fills in the order and position a new entry left empty
        // (the echo of a new order carries its ticket), so those two count
        // only when the request named them. A type of 0 is a buy, not blank.
        for (range, server_filled) in [
            (4..8, false),
            (84..92, true),
            (92..96, false),
            (228..236, true),
        ] {
            let field = &echo[range.clone()];
            let ours = &self.op[range];
            if server_filled && ours.iter().all(|byte| *byte == 0) {
                continue;
            }
            if field.iter().any(|byte| *byte != 0) && field != ours {
                return false;
            }
        }
        for range in [8..72, 164..228] {
            let field = from_utf16_le(&echo[range.clone()]);
            if !field.is_empty() && field != from_utf16_le(&self.op[range]) {
                return false;
            }
        }
        true
    }
}

#[derive(Default)]
struct TradeState {
    active: Option<u32>,
    records: HashMap<u32, TradeRecord>,
}

impl TradeState {
    fn receive(&mut self, frame: &Frame) {
        let id = match frame.cmd_id {
            CMD_TRADE => match self.active {
                Some(id) => id,
                None => return,
            },
            CMD_TRADE_EVENT if frame.body.len() >= 8 => {
                u32::from_le_bytes(frame.body[4..8].try_into().unwrap())
            }
            _ => return,
        };
        let Some(record) = self.records.get_mut(&id) else {
            return;
        };
        if frame.cmd_id == CMD_TRADE_EVENT && !record.matches_echo(&frame.body) {
            return;
        }
        let next = if frame.cmd_id == CMD_TRADE {
            record.acknowledged = true;
            let retcode = frame
                .body
                .get(..4)
                .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
                .unwrap_or(frame.res_code as u32);
            (retcode != 0).then_some(TradeReply {
                retcode,
                deal: 0,
                order: 0,
                price: 0.0,
            })
        } else {
            parse_trade_event(&frame.body).map(|(retcode, deal, order, _, price, _)| TradeReply {
                retcode,
                deal,
                order,
                price,
            })
        };
        if let Some(mut next) = next {
            if let Some(previous) = record.result {
                if previous.terminal() && !next.terminal() {
                    return;
                }
                if next.deal == 0 {
                    next.deal = previous.deal;
                }
                if next.order == 0 {
                    next.order = previous.order;
                }
                if next.price == 0.0 {
                    next.price = previous.price;
                }
            }
            record.result = Some(next);
        }
        if record.acknowledged
            && (record.externally_settled || record.result.is_some_and(TradeReply::terminal))
            && self.active == Some(id)
        {
            self.active = None;
        }
    }
}

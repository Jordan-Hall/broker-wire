//! Correlated operations advanced by the session's regular poll loop.
use super::{Client, TradeOutcome};
use broker_wire_codec::{
    error::{ProtocolError, Result},
    reassembly::Message,
    records::TradeResult,
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

/// Handle identifying an in-flight broker request by command byte and sequence number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Request {
    command: u8,
    sequence: u16,
}

struct Waiting {
    deadline: Instant,
    response: Option<Message>,
}

#[derive(Default)]
pub(super) struct Requests(BTreeMap<Request, Waiting>);

impl Requests {
    pub(super) fn accept(&mut self, message: &Message) {
        let key = Request {
            command: message.command,
            sequence: message.sequence,
        };
        if let Some(waiting) = self.0.get_mut(&key)
            && waiting.response.is_none()
            && Instant::now() < waiting.deadline
        {
            waiting.response = Some(message.clone());
        }
    }
}

/// Trades that may await their final result on one session at once. Each is
/// correlated by its own request ID; the bound keeps a stalled dealer from
/// letting an unbounded number of unconfirmed orders pile up.
pub const MAX_TRADES_IN_FLIGHT: usize = 8;

/// How long `finish_trade` waits for a final result before it reports the
/// trade uncertain. The demo dealer has answered as late as 63 s. The request
/// stays tracked after this, so a later final result is still recorded.
pub const TRADE_RESULT_DEADLINE: Duration = Duration::from_secs(90);

/// Correlation handle for a trade request still awaiting a final broker
/// result, which can be carried across a reconnect to the same account via
/// [`Client::resume_trade_receipts`].
///
/// Its `Debug` output prints only the request ID and learned ticket.
#[derive(Clone)]
pub struct TradePending {
    login: u64,
    server: String,
    request: i32,
    /// Learned from a provisional result; lets a final result that carries
    /// request ID 0 find this request. Never a confirmation by itself.
    ticket: u64,
    pub(super) deadline: Instant,
}

impl std::fmt::Debug for TradePending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TradePending")
            .field("request_id", &self.request)
            .field("ticket", &self.ticket)
            .finish_non_exhaustive()
    }
}

impl TradePending {
    /// Client-assigned trade request ID.
    pub fn request_id(&self) -> i32 {
        self.request
    }

    /// Broker ticket learned from a provisional update, or `0` if none has arrived yet.
    pub fn ticket(&self) -> u64 {
        self.ticket
    }
}

impl Client {
    /// Carry unresolved requests across a reconnect to this same account.
    /// This observes late receipts only; it never retransmits a request.
    pub fn unresolved_trades(&self) -> Vec<TradePending> {
        self.trade_pending.values().cloned().collect()
    }

    /// Number of trade requests currently awaiting a final broker result or settlement.
    pub fn trades_in_flight(&self) -> usize {
        self.trade_pending.len()
    }

    /// Re-register an unresolved [`TradePending`] tracker on a reconnected
    /// client for the same account and server so late receipts can still be
    /// correlated.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if `pending` belongs to a different login
    /// or server, or if its request ID is already tracked.
    pub fn resume_trade_receipts(&mut self, pending: TradePending) -> Result<()> {
        if pending.login != self.state.account.login || pending.server != self.account_server {
            return Err(ProtocolError::new(
                "trade receipt tracker belongs to a different account or server",
            ));
        }
        if self.trade_pending.contains_key(&pending.request) {
            return Err(ProtocolError::new(
                "native trade receipt tracker already active for this request",
            ));
        }
        self.used_trade_ids.insert(pending.request);
        self.trade_pending.insert(pending.request, pending);
        Ok(())
    }

    /// Send an encrypted session request and register a [`Request`] handle to
    /// collect its reply via [`Client::finish_request`].
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if the client is unhealthy, 64 requests are
    /// already pending, sending fails, or a pending sequence number collides.
    pub fn begin_request(&mut self, command: u8, payload: &[u8]) -> Result<Request> {
        if !self.healthy {
            return Err(ProtocolError::new(
                "native state requires a fresh synchronization",
            ));
        }
        self.requests
            .0
            .retain(|_, waiting| Instant::now() < waiting.deadline);
        if self.requests.0.len() >= 64 {
            return Err(ProtocolError::new("too many pending native requests"));
        }
        let sequence = self.session.send_request(command, payload)?;
        let request = Request { command, sequence };
        if self.requests.0.contains_key(&request) {
            self.healthy = false;
            return Err(ProtocolError::new(
                "native request sequence reused while pending",
            ));
        }
        let timeout = Duration::from_secs(if command == 101 { 120 } else { 30 });
        self.requests.0.insert(
            request,
            Waiting {
                deadline: Instant::now() + timeout,
                response: None,
            },
        );
        Ok(request)
    }

    /// Does no socket I/O. Call `poll` between attempts, allowing other work
    /// to run while a slow broker prepares this response.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if `request` is unknown, was already
    /// consumed, or its response deadline has elapsed.
    pub fn finish_request(&mut self, request: Request) -> Result<Option<Message>> {
        let Some(waiting) = self.requests.0.get_mut(&request) else {
            return Err(ProtocolError::new(
                "request deadline exceeded or request already consumed",
            ));
        };
        if let Some(message) = waiting.response.take() {
            self.requests.0.remove(&request);
            return Ok(Some(message));
        }
        if Instant::now() >= waiting.deadline {
            self.requests.0.remove(&request);
            return Err(ProtocolError::new("request deadline exceeded"));
        }
        Ok(None)
    }

    /// A request is transmitted only once. Up to `MAX_TRADES_IN_FLIGHT` may
    /// await their results together; a timed-out dealer request keeps its
    /// place until its final update arrives, the application settles it, or
    /// this session ends. Which requests may safely overlap is the caller's
    /// decision: this layer only correlates each result to its own request.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] before writing if the client is unhealthy,
    /// `record` belongs to another login, the account is read-only, the
    /// request ID is non-positive or already used, or [`MAX_TRADES_IN_FLIGHT`]
    /// trades are already pending. A write error during transmission records
    /// [`TradeOutcome::Uncertain`] and returns `Ok(request_id)`.
    pub fn begin_trade(&mut self, record: &[u8]) -> Result<i32> {
        if !self.healthy {
            return Err(ProtocolError::new(
                "native state requires a fresh synchronization",
            ));
        }
        if broker_wire_codec::trade::trade_record_login(record)? != self.state.account.login {
            return Err(ProtocolError::new(
                "trade request belongs to a different account",
            ));
        }
        if self.session.is_read_only()? {
            return Err(ProtocolError::new("account is read-only"));
        }
        let request = i32::from_le_bytes(record[..4].try_into().unwrap());
        if request <= 0 {
            return Err(ProtocolError::new("trade request ID must be positive"));
        }
        if self.used_trade_ids.contains(&request)
            || self.trade_pending.contains_key(&request)
            || self.trade_results.contains_key(&request)
        {
            return Err(ProtocolError::new(
                "trade request ID already used on this session",
            ));
        }
        if self.trade_pending.len() >= MAX_TRADES_IN_FLIGHT {
            return Err(ProtocolError::new(
                "too many native trades awaiting the broker's final result",
            ));
        }
        self.used_trade_ids.insert(request);
        self.trade_pending.insert(
            request,
            TradePending {
                login: self.state.account.login,
                server: self.account_server.clone(),
                request,
                ticket: 0,
                deadline: Instant::now() + TRADE_RESULT_DEADLINE,
            },
        );
        if let Err(error) = self.session.send_trade(record) {
            self.healthy = false;
            self.trade_results
                .insert(request, TradeOutcome::Uncertain(error.to_string()));
        }
        Ok(request)
    }

    /// Return the recorded [`TradeOutcome`] for `request`, or
    /// `Some(TradeOutcome::Uncertain(_))` if [`TRADE_RESULT_DEADLINE`] has
    /// elapsed while still awaiting a final broker result.
    pub fn finish_trade(&self, request: i32) -> Option<TradeOutcome> {
        self.trade_receipt(request).or_else(|| {
            self.trade_pending
                .get(&request)
                .filter(|pending| Instant::now() >= pending.deadline)
                .map(|_| {
                    TradeOutcome::Uncertain(
                        "trade result deadline exceeded; still awaiting final broker result".into(),
                    )
                })
        })
    }

    /// Returns only an observed result, including final updates received after
    /// the caller's timeout. Provisional tickets are never confirmations.
    pub fn trade_receipt(&self, request: i32) -> Option<TradeOutcome> {
        self.trade_results.get(&request).cloned()
    }

    /// Called only after the application has independently proved execution
    /// from the broker's tagged order, position or deal.
    pub fn settle_trade(&mut self, request: i32) {
        self.trade_pending.remove(&request);
    }

    /// Drain and return `(request_id, outcome)` pairs for all final trade
    /// receipts confirmed since the previous call.
    pub fn take_trade_receipts(&mut self) -> Vec<(i32, TradeOutcome)> {
        std::mem::take(&mut self.changed_trade_results)
    }

    /// The pending request a result belongs to. A result naming its request
    /// goes to that request only. One with request ID 0 goes to the single
    /// pending request whose provisional result carried the same ticket; with
    /// no such request, or more than one, it is dropped rather than guessed.
    fn owner_of(&self, result: &TradeResult) -> Option<i32> {
        if result.request_id != 0 {
            return self
                .trade_pending
                .contains_key(&result.request_id)
                .then_some(result.request_id);
        }
        if result.ticket == 0 {
            return None;
        }
        let mut owners = self
            .trade_pending
            .values()
            .filter(|pending| pending.ticket != 0 && pending.ticket == result.ticket);
        match (owners.next(), owners.next()) {
            (Some(owner), None) => Some(owner.request),
            _ => None,
        }
    }

    pub(super) fn apply_trade_result(&mut self, mut result: TradeResult) {
        let Some(request) = self.owner_of(&result) else {
            return;
        };
        let pending = self
            .trade_pending
            .get_mut(&request)
            .expect("owner is pending");
        if result.ticket != 0 {
            pending.ticket = result.ticket;
        }
        if result.ticket == 0 {
            result.ticket = pending.ticket;
        }
        result.request_id = request;
        if result.status == 10012 {
            self.trade_results.insert(
                request,
                TradeOutcome::Uncertain("broker reported a trade timeout".into()),
            );
            return;
        }
        if result.is_final() {
            self.trade_pending.remove(&request);
            if self.trade_results.len() >= 1024 {
                self.trade_results.pop_first();
            }
            let outcome = TradeOutcome::Confirmed(result);
            if self.changed_trade_results.len() >= 1024 {
                self.changed_trade_results.remove(0);
            }
            self.changed_trade_results.push((request, outcome.clone()));
            self.trade_results.insert(request, outcome);
        }
    }
}

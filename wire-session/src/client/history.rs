//! Serialized native history requests and bounded pagination.
use super::Client;
use broker_wire_codec::{
    bars::{Bar, decode_bar_history},
    error::{ProtocolError, Result},
    records::{Deal, Order},
    requests::{make_cached_tick_history_request, make_trade_history_request},
    subscription::bar_month_request,
    tick_history::{HistoricalTick, TickCache, decode_tick_history, materialize_ticks},
    trade_history::{TradeHistory, decode_trade_history},
};
use std::collections::BTreeMap;
impl Client {
    /// Times are broker-clock seconds, matching the protocol. The application
    /// boundary owns conversion to UTC and timeframe aggregation.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] on transport, decoding, or deal-cache
    /// capacity errors.
    pub fn deals(&mut self, from: i64, to: i64) -> Result<Vec<Deal>> {
        let mut request = DealRequest::new(from, to);
        loop {
            if let Some(deals) = request.advance(self)? {
                return Ok(deals);
            }
            self.poll(std::time::Duration::from_millis(20))?;
        }
    }

    /// Fetch historical orders whose `time_done` falls in `[from, to)` in
    /// broker-clock Unix seconds, sorted by `(time_done, ticket)`.
    ///
    /// Returns an empty `Vec` when `from >= to`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] on transport failure or an unexpected or
    /// malformed history response.
    pub fn orders(&mut self, from: i64, to: i64) -> Result<Vec<Order>> {
        if from >= to {
            return Ok(Vec::new());
        }
        let m = self.request(101, &make_trade_history_request(32, from, to))?;
        let TradeHistory::Orders(mut orders) = decode_trade_history(&m.payload)? else {
            return Err(ProtocolError::new("expected order history"));
        };
        orders.retain(|o| o.time_done >= from && o.time_done < to);
        orders.sort_by_key(|o| (o.time_done, o.ticket));
        Ok(orders)
    }

    /// Broker-clock milliseconds, inclusive start and exclusive end. Requests
    /// are serialized per client; ticks with identical timestamps are retained.
    ///
    /// The broker answers newest day first, from today back to the first day
    /// asked for, a few days an answer: reaching a day N months back costs
    /// every day in between. Only the days in range are kept in memory; see
    /// [`TickWalk`] to stream the days instead.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if `symbol` is unknown, if the range is
    /// outside the date-token calendar range or spans more than 31 days, if
    /// the output exceeds [`broker_wire_codec::tick_history::MAX_TICKS`], or
    /// on transport or decoding failure.
    pub fn ticks(&mut self, symbol: &str, from: i64, to: i64) -> Result<Vec<HistoricalTick>> {
        self.symbol(symbol)?;
        if from >= to {
            return Ok(Vec::new());
        }
        date(from.div_euclid(1000))?;
        date((to - 1).div_euclid(1000))?;
        let first_day = from.div_euclid(86_400_000);
        let last_day = (to - 1).div_euclid(86_400_000);
        if last_day - first_day >= 31 {
            return Err(ProtocolError::new("tick range exceeds 31 days"));
        }
        let mut walk = TickWalk::new(symbol.to_string(), first_day, Vec::new())?;
        let mut output = Vec::new();
        loop {
            let Some(step) = walk.advance(self)? else {
                self.poll(std::time::Duration::from_millis(20))?;
                continue;
            };
            let rows = step
                .days
                .into_iter()
                .filter(|d| (first_day..=last_day).contains(&d.day))
                .flat_map(|d| d.ticks)
                .chain(step.trailing);
            output.extend(rows.filter(|r| r.time_ms >= from && r.time_ms < to));
            if output.len() > broker_wire_codec::tick_history::MAX_TICKS {
                return Err(ProtocolError::new("tick range exceeds four million rows"));
            }
            if step.finished {
                break;
            }
        }
        output.sort_by_key(|t| t.time_ms);
        Ok(output)
    }

    /// Fetch historical M1 bars for `symbol` over `[from, to)` in broker-clock
    /// Unix seconds, paginating backwards via [`BarRequest`].
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if `symbol` is unknown, if pagination fails
    /// or exceeds 256 pages, or on transport or decoding failure.
    pub fn bars(&mut self, symbol: &str, from: i64, to: i64) -> Result<Vec<Bar>> {
        let mut request = BarRequest::new(symbol.to_string(), from, to);
        loop {
            if let Some(bars) = request.advance(self)? {
                return Ok(bars);
            }
            self.poll(std::time::Duration::from_millis(20))?;
        }
    }
}

fn date(seconds: i64) -> Result<(i32, i32, i32)> {
    if !(0..4_039_372_800).contains(&seconds) {
        return Err(ProtocolError::new("history time outside date-token range"));
    }
    let z = seconds / 86400 + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    y += i64::from(m <= 2);
    Ok((y as i32, m as i32, d as i32))
}

/// A nonblocking paginated query. The owner polls the client socket between
/// advances; snapshots, quotes and trade receipts remain available meanwhile.
#[derive(Debug)]
pub struct BarRequest {
    symbol: String,
    from: i64,
    to: i64,
    before: i64,
    pages: usize,
    pending: Option<super::Request>,
    bars: BTreeMap<i64, Bar>,
}
impl BarRequest {
    /// Create a paginated bar-history query for `symbol` over `[from, to)` in
    /// broker-clock Unix seconds.
    pub fn new(symbol: String, from: i64, to: i64) -> Self {
        Self {
            symbol,
            from,
            to,
            before: to.saturating_sub(1),
            pages: 0,
            pending: None,
            bars: BTreeMap::new(),
        }
    }
    /// Advance the query by consuming a completed response or issuing the next
    /// monthly page request.
    ///
    /// Returns `Ok(None)` while waiting for a response, or `Ok(Some(bars))`
    /// sorted chronologically once complete.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if `symbol` is unknown, if a response names
    /// another symbol, if pagination makes no progress or exceeds 256 pages,
    /// if a timestamp is outside the date-token range, or on request or
    /// decoding failure.
    pub fn advance(&mut self, client: &mut Client) -> Result<Option<Vec<Bar>>> {
        client.symbol(&self.symbol)?;
        if self.from >= self.to {
            return Ok(Some(Vec::new()));
        }
        if let Some(request) = self.pending {
            let Some(message) = client.finish_request(request)? else {
                return Ok(None);
            };
            self.pending = None;
            let groups = decode_bar_history(&message.payload)?;
            let mut oldest = self.before;
            let mut found = false;
            for group in groups {
                if group.symbol != self.symbol {
                    return Err(ProtocolError::new("bar response symbol mismatch"));
                }
                for bar in group.bars {
                    found = true;
                    oldest = oldest.min(bar.time);
                    if bar.time >= self.from && bar.time < self.to {
                        self.bars.insert(bar.time, bar);
                    }
                }
            }
            if !found || oldest <= self.from {
                return Ok(Some(std::mem::take(&mut self.bars).into_values().collect()));
            }
            if oldest >= self.before {
                return Err(ProtocolError::new("bar pagination made no progress"));
            }
            self.before = oldest - 1;
        }
        if self.pages >= 256 {
            return Err(ProtocolError::new("bar range exceeds pagination limit"));
        }
        let (year, month, day) = date(self.before)?;
        self.pending =
            Some(client.begin_request(102, &bar_month_request(&self.symbol, year, month, day)?)?);
        self.pages += 1;
        Ok(None)
    }
}

/// One broker day of ticks, as one answer container carried it.
#[derive(Debug, Clone)]
pub struct TickDay {
    /// Broker-clock days since 1970-01-01.
    pub day: i64,
    /// What to send back to have the broker skip this day next time.
    pub cache: TickCache,
    /// Oldest first. A day the broker holds nothing for is empty.
    pub ticks: Vec<HistoricalTick>,
}

/// What one answer of a [`TickWalk`] carried.
#[derive(Debug, Clone, Default)]
pub struct TickStep {
    /// Whole days, newest first.
    pub days: Vec<TickDay>,
    /// The current day's recent ticks, when the answer carried them.
    pub trailing: Vec<HistoricalTick>,
    /// The walk reached the first day asked for, or the broker has no
    /// older days: no more answers will come.
    pub finished: bool,
}

/// Answers a walk may take: one descriptor per day is sent back each time,
/// and the request holds at most 4096 (about eleven years of days).
const MAX_TICK_ROUNDS: usize = 4096;

/// A nonblocking walk of the broker's tick history from today back to
/// `oldest_day`, handing over each answer's days as it arrives so the caller
/// can store them and drop them. Only the days' descriptors are kept. Days
/// whose descriptors are passed in `held` (from an earlier walk, unchanged)
/// are skipped by the broker.
#[derive(Debug)]
pub struct TickWalk {
    symbol: String,
    oldest_day: i64,
    token: (i32, i32, i32),
    held: Vec<TickCache>,
    pending: Option<super::Request>,
    rounds: usize,
    finished: bool,
}

impl TickWalk {
    /// Create a tick-history walk for `symbol` back to `oldest_day`
    /// (broker-clock days since 1970-01-01), skipping days already described in
    /// `held`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if `oldest_day` is outside the date-token
    /// calendar range or if `held` contains more than 4096 entries.
    pub fn new(symbol: String, oldest_day: i64, held: Vec<TickCache>) -> Result<Self> {
        let token = date(oldest_day * 86_400)?;
        if held.len() > MAX_TICK_ROUNDS {
            return Err(ProtocolError::new("tick walk holds more than 4096 days"));
        }
        Ok(Self {
            symbol,
            oldest_day,
            token,
            held,
            pending: None,
            rounds: 0,
            finished: false,
        })
    }

    /// The descriptors of every day the walk has seen or was given.
    pub fn held(&self) -> &[TickCache] {
        &self.held
    }

    /// `Ok(None)` while an answer is awaited: poll the client and call again.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if `symbol` is unknown, if a response names
    /// another symbol or makes no progress, if continuation exceeds 4096 rounds
    /// or held days, or on request or decoding failure.
    pub fn advance(&mut self, client: &mut Client) -> Result<Option<TickStep>> {
        client.symbol(&self.symbol)?;
        if self.finished {
            return Ok(Some(TickStep {
                finished: true,
                ..Default::default()
            }));
        }
        if let Some(request) = self.pending {
            let Some(message) = client.finish_request(request)? else {
                return Ok(None);
            };
            self.pending = None;
            self.rounds += 1;
            let answer = decode_tick_history(&message.payload)?;
            if answer.symbol != self.symbol {
                return Err(ProtocolError::new("tick history symbol mismatch"));
            }
            let mut reached = !answer.more;
            let mut progress = false;
            let mut days = Vec::with_capacity(answer.containers.len());
            for container in answer.containers {
                let day = token_day(container.cache.date)?;
                reached |= day <= self.oldest_day;
                match self
                    .held
                    .iter_mut()
                    .find(|c| c.date == container.cache.date)
                {
                    Some(existing) if *existing == container.cache => {}
                    Some(existing) => {
                        *existing = container.cache.clone();
                        progress = true;
                    }
                    None => {
                        self.held.push(container.cache.clone());
                        progress = true;
                    }
                }
                days.push(TickDay {
                    day,
                    cache: container.cache,
                    ticks: materialize_ticks(&container.ticks)?,
                });
            }
            let trailing = materialize_ticks(answer.trailing.iter().flat_map(|c| &c.ticks))?;
            if !reached {
                if !progress {
                    return Err(ProtocolError::new("tick continuation made no progress"));
                }
                if self.rounds >= MAX_TICK_ROUNDS || self.held.len() > MAX_TICK_ROUNDS {
                    return Err(ProtocolError::new("tick continuation limit exceeded"));
                }
            }
            self.finished = reached;
            return Ok(Some(TickStep {
                days,
                trailing,
                finished: reached,
            }));
        }
        let (year, month, day) = self.token;
        let request =
            make_cached_tick_history_request(&self.symbol, year, month, day, 0, &self.held)?;
        self.pending = Some(client.begin_request(105, &request)?);
        Ok(None)
    }
}

/// Broker-clock days since 1970 of a tick container's date field, which
/// packs the calendar date as the request's date token does.
///
/// # Errors
///
/// Returns a [`ProtocolError`] if the unpacked month is outside `1..=12` or
/// the day is outside `1..=31`.
pub fn token_day(token: u16) -> Result<i64> {
    let (y, m, d) = (
        1970 + i64::from(token >> 9),
        i64::from((token >> 5) & 15),
        i64::from(token & 31),
    );
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(ProtocolError::new("tick container date outside calendar"));
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    Ok(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
}

/// Nonblocking deal-history query over `[from, to)` in broker-clock Unix
/// seconds, backed by the client's session deal cache.
#[derive(Debug)]
pub struct DealRequest {
    from: i64,
    to: i64,
    pending: Option<super::Request>,
}
impl DealRequest {
    /// Create a deal-history query covering `[from, to)` in broker-clock Unix seconds.
    pub fn new(from: i64, to: i64) -> Self {
        Self {
            from,
            to,
            pending: None,
        }
    }
    /// Advance the query, returning cached deals immediately when covered or
    /// issuing/completing a command 101 request.
    ///
    /// Returns `Ok(None)` while waiting for a response, or `Ok(Some(deals))`
    /// sorted by `(time, ticket)`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] on request failure, unexpected response
    /// type, decoding error, or deal-cache capacity overflow.
    pub fn advance(&mut self, client: &mut Client) -> Result<Option<Vec<Deal>>> {
        if self.from >= self.to {
            return Ok(Some(Vec::new()));
        }
        if let Some(request) = self.pending {
            let Some(message) = client.finish_request(request)? else {
                return Ok(None);
            };
            let TradeHistory::Deals(deals) = decode_trade_history(&message.payload)? else {
                return Err(ProtocolError::new("expected deal history"));
            };
            client.deal_cache.seed(self.from, self.to, deals)?;
            self.pending = None;
            return Ok(Some(client.deal_cache.range(self.from, self.to)));
        }
        if client
            .deal_cache
            .covers(self.from, self.to, super::state_time(&client.state))
        {
            return Ok(Some(client.deal_cache.range(self.from, self.to)));
        }
        self.pending =
            Some(client.begin_request(101, &make_trade_history_request(33, self.from, self.to))?);
        Ok(None)
    }
}

/// Coverage is earned only by a full history response. Pushed executions then
/// extend it during this same synchronized session; a reconnect starts fresh.
pub(super) struct DealCache {
    rows: BTreeMap<u64, Deal>,
    pushed: std::collections::BTreeSet<u64>,
    covered: Vec<(i64, i64)>,
    live_since: Option<i64>,
}
impl DealCache {
    pub(super) fn new(live_since: Option<i64>) -> Self {
        Self {
            rows: BTreeMap::new(),
            pushed: Default::default(),
            covered: Vec::new(),
            live_since,
        }
    }
    pub(super) fn push(&mut self, change: broker_wire_codec::updates::Change, deal: Deal) {
        if deal.ticket == 0 {
            return;
        }
        self.pushed.insert(deal.ticket);
        if change == broker_wire_codec::updates::Change::Delete {
            self.rows.remove(&deal.ticket);
        } else {
            self.rows.insert(deal.ticket, deal);
        }
        self.bound();
    }
    fn seed(&mut self, from: i64, to: i64, deals: Vec<Deal>) -> Result<()> {
        self.rows.retain(|ticket, deal| {
            self.pushed.contains(ticket) || deal.time < from || deal.time >= to
        });
        for deal in deals {
            if deal.ticket != 0 && !self.pushed.contains(&deal.ticket) {
                self.rows.insert(deal.ticket, deal);
            }
        }
        self.covered.push((from, to));
        self.covered.sort_unstable();
        let mut merged: Vec<(i64, i64)> = Vec::new();
        for (from, to) in self.covered.drain(..) {
            if let Some(last) = merged.last_mut().filter(|last| from <= last.1) {
                last.1 = last.1.max(to);
            } else {
                merged.push((from, to));
            }
        }
        self.covered = merged;
        if self.rows.len() > 200_000 || self.covered.len() > 1024 {
            self.bound();
            return Err(ProtocolError::new("deal history cache capacity exceeded"));
        }
        Ok(())
    }
    fn bound(&mut self) {
        // Forget coverage rather than falsely returning a truncated history.
        if self.rows.len() > 200_000 || self.pushed.len() > 200_000 || self.covered.len() > 1024 {
            self.rows.clear();
            self.pushed.clear();
            self.covered.clear();
            self.live_since = None;
        }
    }
    fn covers(&self, from: i64, to: i64, now: Option<i64>) -> bool {
        self.covered.iter().any(|&(start, end)| {
            start <= from
                && (to <= end
                    || self
                        .live_since
                        .zip(now)
                        .is_some_and(|(live, now)| end >= live && to <= now))
        })
    }
    fn range(&self, from: i64, to: i64) -> Vec<Deal> {
        let mut rows: Vec<_> = self
            .rows
            .values()
            .filter(|d| d.time >= from && d.time < to)
            .cloned()
            .collect();
        rows.sort_by_key(|d| (d.time, d.ticket));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broker_wire_codec::updates::Change;
    fn deal(ticket: u64, time: i64, profit: f64) -> Deal {
        let mut bytes = [0; 672];
        bytes[..8].copy_from_slice(&ticket.to_le_bytes());
        bytes[104..112].copy_from_slice(&time.to_le_bytes());
        bytes[232..240].copy_from_slice(&profit.to_le_bytes());
        Deal::parse(&bytes).unwrap()
    }
    #[test]
    fn a_container_date_is_the_calendar_day_its_token_packs() {
        // 2026-11-16, as a broker container carried it
        assert_eq!(token_day(29040).unwrap(), 20773);
        assert_eq!(token_day(29040).unwrap() * 86_400, 1_794_787_200);
        // the request token and the container date are the same encoding
        let token = broker_wire_codec::subscription::date_token(2024, 2, 29).unwrap();
        assert_eq!(
            date(token_day(token).unwrap() * 86_400).unwrap(),
            (2024, 2, 29)
        );
        assert!(token_day(0).is_err());
    }
    #[test]
    fn cold_push_is_not_complete_history_and_response_cannot_overwrite_newer_push() {
        let mut cache = DealCache::new(Some(100));
        cache.push(Change::Add, deal(1, 110, 7.0));
        assert!(!cache.covers(0, 120, Some(120)));
        cache
            .seed(0, 101, vec![deal(1, 110, 3.0), deal(2, 10, 2.0)])
            .unwrap();
        assert!(cache.covers(0, 120, Some(120)));
        assert_eq!(
            cache
                .range(0, 120)
                .iter()
                .find(|d| d.ticket == 1)
                .unwrap()
                .profit,
            7.0
        );
        assert!(!cache.covers(0, 121, Some(120)));
    }
    #[test]
    fn deletion_tombstone_survives_late_history_and_reconnect_loses_coverage() {
        let mut cache = DealCache::new(Some(100));
        cache.push(Change::Delete, deal(1, 90, 0.0));
        cache.seed(0, 101, vec![deal(1, 90, 3.0)]).unwrap();
        assert!(cache.range(0, 120).is_empty());
        assert!(!DealCache::new(Some(100)).covers(0, 120, Some(120)));
    }
    #[test]
    fn disjoint_old_ranges_do_not_cover_a_gap_or_extend_without_live_overlap() {
        let mut cache = DealCache::new(Some(100));
        cache.seed(0, 30, Vec::new()).unwrap();
        cache.seed(50, 80, Vec::new()).unwrap();
        assert!(!cache.covers(0, 80, Some(120)));
        assert!(!cache.covers(50, 120, Some(120)));
        cache.seed(30, 101, Vec::new()).unwrap();
        assert!(cache.covers(0, 120, Some(120)));
    }
}

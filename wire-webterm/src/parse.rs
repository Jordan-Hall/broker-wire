//! Account, symbol, quote, position, deal and candle decoders.
//!
//! Times in these records are the server's clock, as sent. The account frame
//! carries the server's offset from UTC ([`Account::timezone_shift_seconds`]);
//! the session converts to UTC at its edge.

use crate::protocol::{LOT_MULTIPLIER, ORDER_REC_SIZE, QUOTE_SIZE, from_utf16_le};
use flate2::read::ZlibDecoder;
use std::collections::HashMap;
use std::io::Read;

/// Account state from the account frame ([`parse_account`]).
#[derive(Debug, Clone, Default)]
pub struct Account {
    /// The account's login number (supplied by the caller, not read from the frame).
    pub login: u64,
    /// Balance in the account currency.
    pub balance: f64,
    /// Equity in the account currency; falls back to [`balance`](Self::balance)
    /// when the frame reports zero.
    pub equity: f64,
    /// Account currency code, for example `USD`.
    pub currency: String,
    /// Trade server name; the caller's own server name if the frame omits it.
    pub server: String,
    /// Account leverage as sent (the `N` of `1:N`).
    pub leverage: u16,
    /// Seconds the server clock runs ahead of UTC. Candles, deals and
    /// positions carry server-clock times.
    pub timezone_shift_seconds: i64,
    /// Nonzero when the server applies a daylight-saving rule on top of the
    /// shift. Not yet observed, so not interpreted.
    pub daylight_mode: u8,
}

/// A tradable instrument, from the symbol list ([`parse_symbol_list`]) and,
/// once read, its full specification ([`parse_symbol_info`]).
#[derive(Debug, Clone, Default)]
pub struct Symbol {
    /// Symbol name as the broker spells it.
    pub name: String,
    /// The server's numeric id for the symbol, used in subscriptions and
    /// quote records.
    pub id: u32,
    /// Number of decimal places in the symbol's prices.
    pub digits: u32,
    /// Smallest price increment. From the symbol list this is derived as
    /// `10^-digits` (or `1.0` when `digits` is 0); from the full
    /// specification it is the value the server sent.
    pub point: f64,
    /// As the server sends it, in the profit currency; zero for most
    /// instruments, whose tick value follows from contract size and tick size.
    pub tick_size: f64,
    /// Value of one tick for one lot, as the server sends it; may be zero
    /// (see [`tick_size`](Self::tick_size)).
    pub tick_value: f64,
    /// Units of the instrument in one lot.
    pub contract_size: f64,
    /// Minimum order volume, in lots.
    pub min_volume: f64,
    /// Volume increment, in lots.
    pub volume_step: f64,
    /// Maximum order volume, in lots.
    pub max_volume: f64,
    /// Instrument margin calculation mode: 0 forex, 2 CFD, 4 CFD leverage, 5 forex no
    /// leverage, and so on.
    pub calc_mode: u32,
    /// Base currency code of the instrument.
    pub base_currency: String,
    /// Currency in which profit is calculated.
    pub profit_currency: String,
    /// Currency in which margin is calculated.
    pub margin_currency: String,
    /// Trading-permission mode, as the server sends it.
    pub trade_mode: u32,
    /// Order execution mode, as the server sends it.
    pub execution_mode: u32,
    /// Bit mask of allowed order-filling policies, as the server sends it.
    pub filling_flags: u32,
    /// Minimum distance for stop levels, as the server sends it.
    pub stops_level: u32,
    /// Distance within which orders cannot be modified, as the server sends it.
    pub freeze_level: u32,
    /// True once the full specification (`CMD_SYMBOL_INFO`) has been read.
    /// The symbol list alone carries only the name, digits, id and
    /// calculation mode; every other trading field is zero until then.
    pub full: bool,
}

/// A bid/ask quote for one symbol.
#[derive(Debug, Clone, Default)]
pub struct Quote {
    /// Symbol name.
    pub symbol: String,
    /// The server's numeric symbol id.
    pub symbol_id: u32,
    /// Bid price, already scaled by the symbol's digits.
    pub bid: f64,
    /// Ask price, already scaled by the symbol's digits.
    pub ask: f64,
    /// Milliseconds since the Unix epoch. [`parse_quotes`] stamps the local
    /// clock at decode time; [`parse_tick_stats`] carries the server clock.
    pub time_ms: i64,
}

/// An open position ([`position_at`]).
#[derive(Debug, Clone, Default)]
pub struct Position {
    /// Position ticket.
    pub ticket: i64,
    /// Client strategy tag (magic identifier) at byte offset 172 in the position record.
    pub magic: i64,
    /// Symbol name.
    pub symbol: String,
    /// Direction as sent: `0` buy, `1` sell.
    pub side: u32,
    /// Volume in lots.
    pub volume: f64,
    /// Open price.
    pub price: f64,
    /// Stop-loss price, `0.0` when none.
    pub sl: f64,
    /// Take-profit price, `0.0` when none.
    pub tp: f64,
    /// Floating profit as sent.
    pub profit: f64,
    /// Accumulated swap as sent.
    pub swap: f64,
    /// Commission as sent.
    pub commission: f64,
    /// Open time in seconds, server clock.
    pub time: i64,
    /// Position comment.
    pub comment: String,
}

/// A pending order ([`order_at`]).
#[derive(Debug, Clone, Default)]
pub struct Order {
    /// Order ticket.
    pub ticket: i64,
    /// Client strategy tag (magic identifier) at byte offset 224 in the order record.
    pub magic: i64,
    /// Symbol name.
    pub symbol: String,
    /// Order type as sent by the server.
    pub kind: u32,
    /// Volume in lots.
    pub volume: f64,
    /// Order price.
    pub price: f64,
    /// Stop-loss price, `0.0` when none.
    pub sl: f64,
    /// Take-profit price, `0.0` when none.
    pub tp: f64,
    /// Setup time, on the server clock until the session shifts it.
    pub time: i64,
    /// Order comment.
    pub comment: String,
    /// Limit price of a stop-limit order, as sent.
    pub stop_limit: f64,
    /// Broker expiration policy: GTC, day, specified, or specified day.
    pub expiration_type: u32,
    /// Expiry on the server clock, 0 for good-till-cancelled.
    pub expiry: i64,
}

/// Deal entry: the deal opened a position.
pub const ENTRY_IN: u32 = 0;
/// Deal entry: the deal closed a position (or part of one).
pub const ENTRY_OUT: u32 = 1;
/// Deal entry: the deal flipped a position to the opposite direction.
pub const ENTRY_INOUT: u32 = 2;
/// Deal entry: the deal closed a position by an opposite one.
pub const ENTRY_OUT_BY: u32 = 3;

/// One executed deal from the history ([`parse_deals`]).
#[derive(Debug, Clone, Default)]
pub struct Deal {
    /// Deal ticket.
    pub ticket: i64,
    /// Ticket of the order that produced the deal.
    pub order: i64,
    /// The position this deal opened, changed or closed.
    pub position: i64,
    /// Client strategy tag (magic identifier) of the deal.
    pub magic: i64,
    /// Symbol name.
    pub symbol: String,
    /// Execution deal type: 0 buy, 1 sell, 2 balance, 3 credit and so on.
    pub kind: u32,
    /// `ENTRY_IN`, `ENTRY_OUT`, `ENTRY_INOUT` or `ENTRY_OUT_BY`.
    pub entry: u32,
    /// Volume in lots.
    pub volume: f64,
    /// Execution price.
    pub price: f64,
    /// Stop-loss price at execution, `0.0` when none.
    pub sl: f64,
    /// Take-profit price at execution, `0.0` when none.
    pub tp: f64,
    /// Realised profit as sent.
    pub profit: f64,
    /// Commission as sent (offset unconfirmed, see [`DEAL_REC_SIZE`]).
    pub commission: f64,
    /// Swap as sent.
    pub swap: f64,
    /// Contract size of the symbol at the time of the deal.
    pub contract_size: f64,
    /// Seconds on the server clock.
    pub time: i64,
    /// Milliseconds on the server clock.
    pub time_ms: i64,
    /// Deal comment.
    pub comment: String,
}

/// One OHLC bar ([`parse_candles`]).
#[derive(Debug, Clone, Default)]
pub struct Candle {
    /// Bar open time in seconds, server clock.
    pub time: i64,
    /// Open price.
    pub open: f64,
    /// High price.
    pub high: f64,
    /// Low price.
    pub low: f64,
    /// Close price.
    pub close: f64,
    /// Volume as sent.
    pub volume: f64,
}

/// Decodes the account frame body (`CMD_ACCOUNT`).
///
/// `login` and `server` come from the caller; `server` is used only when the
/// frame carries none. A body that is too short never fails: the missing
/// fields decode as zero or empty.
pub fn parse_account(body: &[u8], login: u64, server: &str) -> Account {
    // u8, i32, i32, f64, f64, w32, u32, u32, w128, u16, w64, w128, i32, u8, ...
    let mut o = 0usize;
    let take = |o: &mut usize, n: usize| -> &[u8] {
        let s = (*o).min(body.len());
        *o = (*o + n).min(body.len());
        &body[s..*o]
    };
    let _ = take(&mut o, 1);
    let _ = take(&mut o, 4);
    let _ = take(&mut o, 4);
    let balance = f64_at(take(&mut o, 8));
    let mut equity = f64_at(take(&mut o, 8));
    let currency = from_utf16_le(take(&mut o, 64));
    let _ = take(&mut o, 4);
    let _ = take(&mut o, 4);
    let _ = take(&mut o, 256);
    let leverage = u16_at(take(&mut o, 2));
    let parsed_server = from_utf16_le(take(&mut o, 128));
    let _ = take(&mut o, 256);
    // Matched the native session's server time zone (180 minutes) on every
    // account checked. The two doubles further on were once read as profit
    // and margin; they held 50 and 20 on every account whatever was open, so
    // this frame does not carry the account's margin.
    let timezone_shift_seconds = u32_at(take(&mut o, 4)) as i32 as i64;
    let daylight_mode = take(&mut o, 1).first().copied().unwrap_or(0);
    if equity == 0.0 {
        equity = balance;
    }
    Account {
        login,
        balance,
        equity,
        currency,
        server: if parsed_server.is_empty() {
            server.to_string()
        } else {
            parsed_server
        },
        leverage,
        timezone_shift_seconds,
        daylight_mode,
    }
}

fn f64_at(b: &[u8]) -> f64 {
    if b.len() < 8 {
        return 0.0;
    }
    f64::from_le_bytes(b[..8].try_into().unwrap())
}
fn u16_at(b: &[u8]) -> u16 {
    if b.len() < 2 {
        return 0;
    }
    u16::from_le_bytes(b[..2].try_into().unwrap())
}
fn u32_at(b: &[u8]) -> u32 {
    if b.len() < 4 {
        return 0;
    }
    u32::from_le_bytes(b[..4].try_into().unwrap())
}
fn i64_at(b: &[u8]) -> i64 {
    if b.len() < 8 {
        return 0;
    }
    i64::from_le_bytes(b[..8].try_into().unwrap())
}
fn u64_at(b: &[u8]) -> u64 {
    if b.len() < 8 {
        return 0;
    }
    u64::from_le_bytes(b[..8].try_into().unwrap())
}

/// Bytes in one symbol-list record: w32 name, w64 description, u32 digits,
/// u32 id, w128 path, u32 calculation mode, 64 bytes, 2 bytes.
pub const SYMBOL_LIST_REC_SIZE: usize = 526;

/// Decodes a `CMD_SYMBOLS` body into symbols keyed by name.
///
/// The body is a 4-byte prefix followed by a zlib stream holding the list read
/// by [`parse_symbol_list`]. A body of 4 bytes or fewer yields an empty map; if
/// zlib decoding fails, a raw-deflate decode is tried and its (possibly
/// zero-padded) output is parsed instead.
pub fn parse_symbols(body: &[u8]) -> HashMap<String, Symbol> {
    let compressed = if body.len() > 4 {
        &body[4..]
    } else {
        return HashMap::new();
    };
    let mut raw = Vec::new();
    if ZlibDecoder::new(compressed).read_to_end(&mut raw).is_err() {
        let mut dec = flate2::Decompress::new(false);
        let mut out = vec![0u8; compressed.len().saturating_mul(8).max(64)];
        let _ = dec.decompress(compressed, &mut out, flate2::FlushDecompress::Finish);
        raw = out;
    }
    parse_symbol_list(&raw)
}

/// The decompressed symbol list: u32 count, then fixed-size records.
///
/// Returns symbols keyed by name with only the name, digits, point, id and
/// calculation mode filled in ([`Symbol::full`] is `false`). Records with an
/// empty name are skipped and a truncated final record is ignored.
pub fn parse_symbol_list(raw: &[u8]) -> HashMap<String, Symbol> {
    if raw.len() < 4 {
        return HashMap::new();
    }
    let count = u32_at(raw) as usize;
    let mut map = HashMap::new();
    for rec in raw[4..]
        .as_chunks::<SYMBOL_LIST_REC_SIZE>()
        .0
        .iter()
        .take(count)
    {
        let name = from_utf16_le(&rec[..64]);
        if name.is_empty() {
            continue;
        }
        let digits = u32_at(&rec[192..]);
        let point = if digits > 0 {
            10f64.powi(-(digits as i32))
        } else {
            1.0
        };
        map.insert(
            name.clone(),
            Symbol {
                name,
                digits,
                id: u32_at(&rec[196..]),
                point,
                calc_mode: u32_at(&rec[456..]),
                ..Default::default()
            },
        );
    }
    map
}

/// Bytes in one full symbol specification (`CMD_SYMBOL_INFO`).
pub const SYMBOL_INFO_REC_SIZE: usize = 3068;

/// Full specifications: u32 count, then one record per requested symbol id.
/// Offsets were matched against the native session's symbol records for 13
/// instruments with five different contract sizes; the order of neighbouring
/// fields of equal value on that server (tick value before tick size, volume
/// minimum, maximum then step) follows the web terminal's own schema.
///
/// Records with an empty name are skipped. Every returned symbol has
/// [`Symbol::full`] set. An empty or truncated body yields an empty vector.
pub fn parse_symbol_info(body: &[u8]) -> Vec<Symbol> {
    if body.len() < 4 {
        return vec![];
    }
    let count = u32_at(body) as usize;
    if count == 0 {
        return vec![];
    }
    let records = body.len() - 4;
    // A newer server may append fields: step by the record size the reply
    // declares, never less than the fields read here.
    let size = if records.is_multiple_of(count) && records / count >= 1896 {
        records / count
    } else {
        SYMBOL_INFO_REC_SIZE
    };
    body[4..]
        .chunks_exact(size)
        .take(count)
        .filter_map(|r| {
            let name = from_utf16_le(&r[..64]);
            if name.is_empty() {
                return None;
            }
            let lots = |at: usize| u64_at(&r[at..]) as f64 / LOT_MULTIPLIER;
            Some(Symbol {
                name,
                id: u32_at(&r[1412..]),
                digits: u32_at(&r[1392..]),
                point: f64_at(&r[1396..]),
                base_currency: from_utf16_le(&r[1276..1308]),
                profit_currency: from_utf16_le(&r[1308..1340]),
                margin_currency: from_utf16_le(&r[1340..1372]),
                tick_value: f64_at(&r[1440..]),
                tick_size: f64_at(&r[1448..]),
                contract_size: f64_at(&r[1456..]),
                calc_mode: u32_at(&r[1468..]),
                trade_mode: u32_at(&r[1800..]),
                stops_level: u32_at(&r[1804..]),
                freeze_level: u32_at(&r[1808..]),
                execution_mode: u32_at(&r[1812..]),
                filling_flags: u32_at(&r[1816..]),
                min_volume: lots(1872),
                max_volume: lots(1880),
                volume_step: lots(1888),
                full: true,
            })
        })
        .collect()
}

/// Bytes in one tick-statistics record (`CMD_TICK_STATS`), pushed after a
/// subscription: the last bid and ask with their server time, even when the
/// market is closed and no quote will stream.
pub const TICK_STATS_REC_SIZE: usize = 274;

/// Last quotes from a tick-statistics push. `time_ms` is the server clock.
///
/// Records whose symbol id is not in `symbols`, or whose bid or ask is not
/// positive, are dropped. Prices are scaled by the symbol's digits.
pub fn parse_tick_stats(body: &[u8], symbols: &HashMap<String, Symbol>) -> Vec<Quote> {
    let by_id: HashMap<u32, &Symbol> = symbols.values().map(|s| (s.id, s)).collect();
    body.as_chunks::<TICK_STATS_REC_SIZE>()
        .0
        .iter()
        .filter_map(|r| {
            let sym = by_id.get(&u32_at(r))?;
            let div = 10f64.powi(sym.digits as i32);
            let (bid, ask) = (f64_at(&r[20..]) / div, f64_at(&r[44..]) / div);
            (bid > 0.0 && ask > 0.0).then(|| Quote {
                symbol: sym.name.clone(),
                symbol_id: sym.id,
                bid,
                ask,
                time_ms: i64_at(&r[208..]),
            })
        })
        .collect()
}

/// Decodes a streamed quote push (`CMD_QUOTES`) into quotes.
///
/// Reads [`QUOTE_SIZE`]-byte records and ignores a short tail. Records whose
/// symbol id is not in `symbols` are skipped. Prices are scaled by the
/// symbol's digits and every quote's `time_ms` is the local clock at decode
/// time.
pub fn parse_quotes(body: &[u8], symbols: &HashMap<String, Symbol>) -> Vec<Quote> {
    let mut out = Vec::new();
    let mut p = 0;
    let by_id: HashMap<u32, &Symbol> = symbols.values().map(|s| (s.id, s)).collect();
    while p + QUOTE_SIZE <= body.len() {
        let rec = &body[p..p + QUOTE_SIZE];
        let id = u32_at(rec);
        let raw_bid = f64_at(&rec[12..]);
        let raw_ask = f64_at(&rec[20..]);
        p += QUOTE_SIZE;
        let Some(sym) = by_id.get(&id) else { continue };
        let div = 10f64.powi(sym.digits as i32);
        out.push(Quote {
            symbol: sym.name.clone(),
            symbol_id: id,
            bid: raw_bid / div,
            ask: raw_ask / div,
            time_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0),
        });
    }
    out
}

/// Fixed byte size of a single serialized position record (344 bytes).
pub fn pos_size() -> usize {
    8 + 8
        + 4
        + 4
        + 64
        + 4
        + 8
        + 8
        + 8
        + 8
        + 8
        + 8
        + 8
        + 8
        + 8
        + 8
        + 8
        + 8
        + 64
        + 8
        + 4
        + 4
        + 4
        + 64
        + 4
        + 4
}

/// Decodes the position section of a `CMD_POSITIONS` body: a `u32` count then
/// that many [`pos_size`]-byte records.
///
/// Stops early at a truncated record, returning the positions read so far.
pub fn parse_positions(body: &[u8]) -> Vec<Position> {
    if body.len() < 4 {
        return vec![];
    }
    let pos_cnt = u32_at(body) as usize;
    let size = pos_size();
    let mut o = 4usize;
    let mut out = Vec::new();
    for _ in 0..pos_cnt {
        if o + size > body.len() {
            break;
        }
        out.push(position_at(&body[o..o + size]));
        o += size;
    }
    out
}

/// One 344-byte position record.
///
/// # Panics
///
/// Panics if `rec` is shorter than 252 bytes. Pass a full [`pos_size`] record.
pub fn position_at(rec: &[u8]) -> Position {
    let ticket = i64_at(rec);
    let time = u32_at(&rec[16..]) as i64;
    let symbol = from_utf16_le(&rec[24..88]);
    let side = u32_at(&rec[88..]);
    let price = f64_at(&rec[92..]);
    let sl = f64_at(&rec[108..]);
    let tp = f64_at(&rec[116..]);
    let volume = u64_at(&rec[124..]) as f64 / LOT_MULTIPLIER;
    let profit = f64_at(&rec[132..]);
    let commission = f64_at(&rec[156..]);
    let swap = f64_at(&rec[164..]);
    let comment = from_utf16_le(&rec[188..252]);
    let magic = u64_at(&rec[172..]) as i64;
    Position {
        ticket,
        magic,
        symbol,
        side,
        volume,
        price,
        sl,
        tp,
        profit,
        swap,
        commission,
        time,
        comment,
    }
}

/// Decodes the pending orders of a `CMD_POSITIONS` body.
///
/// The orders follow the positions: a `u32` order count then that many
/// [`ORDER_REC_SIZE`]-byte records. Returns an empty vector if the order
/// section is missing and stops early at a truncated record.
pub fn parse_orders(body: &[u8]) -> Vec<Order> {
    if body.len() < 4 {
        return vec![];
    }
    let pos_cnt = u32_at(body) as usize;
    let mut o = 4 + pos_cnt * pos_size();
    if o + 4 > body.len() {
        return vec![];
    }
    let order_cnt = u32_at(&body[o..]) as usize;
    o += 4;
    let mut out = Vec::new();
    for _ in 0..order_cnt {
        if o + ORDER_REC_SIZE > body.len() {
            break;
        }
        out.push(order_at(&body[o..o + ORDER_REC_SIZE]));
        o += ORDER_REC_SIZE;
    }
    out
}

/// One 356-byte order record.
///
/// # Panics
///
/// Panics if `rec` is shorter than 304 bytes. Pass a full [`ORDER_REC_SIZE`]
/// record.
pub fn order_at(rec: &[u8]) -> Order {
    // The web terminal's own order schema: u64 ticket, w32 external id,
    // w32 symbol, 7 x u32 (setup, expiry, done, type, filling, time type,
    // reason), 5 x f64 (price, stop-limit, current, sl, tp), u64 initial
    // and current volume, u32 state, u64 magic, u64 position, w32 comment.
    Order {
        ticket: i64_at(rec),
        magic: u64_at(&rec[224..]) as i64,
        symbol: from_utf16_le(&rec[72..136]),
        kind: u32_at(&rec[148..]),
        volume: u64_at(&rec[212..]) as f64 / LOT_MULTIPLIER,
        price: f64_at(&rec[164..]),
        stop_limit: f64_at(&rec[172..]),
        sl: f64_at(&rec[188..]),
        tp: f64_at(&rec[196..]),
        time: u32_at(&rec[136..]) as i64,
        expiration_type: u32_at(&rec[156..]),
        expiry: u32_at(&rec[140..]) as i64,
        comment: from_utf16_le(&rec[240..304]),
    }
}

/// A change to the account the server pushes as command 10: the only way a
/// session learns of its own and anyone else's trades, since command 4
/// answers with the book as it was at login.
#[derive(Debug, Clone)]
pub enum BookUpdate {
    /// An order added or changed (`removed` false) or gone.
    Order {
        /// The order as the server now reports it.
        order: Order,
        /// True when the order no longer exists (action 2 in the push).
        removed: bool,
    },
    /// A position as it now is; volume 0 means it closed.
    Position(Position),
    /// Balance and credit after a deal that changed them.
    Balance {
        /// New account balance.
        balance: f64,
        /// New account credit.
        credit: f64,
    },
}

/// Read a command-10 push. Every item starts with u32 kind, u32, u32 action.
/// Kind 0 carries an order (action 2 removes it); kind 2 a deal, the
/// position after it and five f64 of account state (balance first, then
/// credit), then a counted list of deals and one of positions.
///
/// Items that are neither orders (kind 0) nor deals (kind 2) are skipped. A
/// truncated item ends the scan, returning the updates decoded so far.
pub fn parse_book_updates(body: &[u8]) -> Vec<BookUpdate> {
    let mut out = Vec::new();
    if body.len() < 12 {
        return out;
    }
    let pos = pos_size();
    let mut o = 0usize;
    while o + 12 <= body.len() {
        let kind = u32_at(&body[o..]);
        let action = u32_at(&body[o + 8..]);
        if kind == 2 {
            let head = 12 + DEAL_REC_SIZE + pos + 40;
            if o + head + 4 > body.len() {
                break;
            }
            let p = o + 12 + DEAL_REC_SIZE;
            let position = position_at(&body[p..p + pos]);
            if action == 0 {
                let b = p + pos;
                out.push(BookUpdate::Balance {
                    balance: f64_at(&body[b..]),
                    credit: f64_at(&body[b + 8..]),
                });
            }
            if position.ticket != 0 {
                out.push(BookUpdate::Position(position));
            }
            let mut q = o + head;
            let deals = u32_at(&body[q..]) as usize;
            q += 4 + deals * DEAL_REC_SIZE;
            if q + 4 > body.len() {
                break;
            }
            let positions = u32_at(&body[q..]) as usize;
            q += 4;
            for _ in 0..positions {
                if q + pos > body.len() {
                    break;
                }
                out.push(BookUpdate::Position(position_at(&body[q..q + pos])));
                q += pos;
            }
            o = q;
        } else {
            if o + 12 + ORDER_REC_SIZE > body.len() {
                break;
            }
            if kind == 0 {
                out.push(BookUpdate::Order {
                    order: order_at(&body[o + 12..o + 12 + ORDER_REC_SIZE]),
                    removed: action == 2,
                });
            }
            o += 12 + ORDER_REC_SIZE;
        }
    }
    out
}

/// Bytes in one web-terminal deal record: i64 ticket, w32 external id, i64
/// order, i64 time, w32 symbol, u32 type, u32 entry, 4 x f64 (price, position
/// price, sl, tp), u64 volume, 5 x f64 (profit, profit rate, margin rate,
/// commission, swap), i64 magic, i64 position, w32 comment, f64 contract
/// size, 5 x u32 (the second is the digits of money, the fourth the
/// milliseconds of the time), f64.
///
/// A history reply is a u32 count and that many deals, then a u32 count and
/// the order history. The body therefore does not divide into deals, and the
/// stride is fixed: an earlier guess from the body length read 940 bytes per
/// deal on an account with order history, and every deal after the first
/// from the wrong place.
///
/// Every field except commission was matched against the native session's
/// deal history for the same accounts: 485 deals with entries in, out and
/// out-by. In/out reversal needs a netting account and was not seen.
/// Commission was zero throughout, so its offset is unconfirmed.
pub const DEAL_REC_SIZE: usize = 356;

/// Decodes the deal section of a history reply (`CMD_DEALS`): a `u32` count
/// then up to that many [`DEAL_REC_SIZE`]-byte records. The trailing order
/// history is ignored, and a truncated final record is dropped.
pub fn parse_deals(body: &[u8]) -> Vec<Deal> {
    if body.len() < 4 {
        return vec![];
    }
    let count = u32_at(body) as usize;
    body[4..]
        .as_chunks::<DEAL_REC_SIZE>()
        .0
        .iter()
        .take(count)
        .map(|rec| {
            let time = i64_at(&rec[80..]);
            Deal {
                ticket: i64_at(rec),
                order: i64_at(&rec[72..]),
                time,
                time_ms: time * 1000 + u32_at(&rec[340..]).min(999) as i64,
                symbol: from_utf16_le(&rec[88..152]),
                kind: u32_at(&rec[152..]),
                entry: u32_at(&rec[156..]),
                price: f64_at(&rec[160..]),
                sl: f64_at(&rec[176..]),
                tp: f64_at(&rec[184..]),
                volume: u64_at(&rec[192..]) as f64 / LOT_MULTIPLIER,
                profit: f64_at(&rec[200..]),
                commission: f64_at(&rec[224..]),
                swap: f64_at(&rec[232..]),
                magic: i64_at(&rec[240..]),
                position: i64_at(&rec[248..]),
                comment: from_utf16_le(&rec[256..320]),
                contract_size: f64_at(&rec[320..]),
            }
        })
        .collect()
}

/// Decodes a candle-history reply (`CMD_RATES`) as consecutive 48-byte bars:
/// an `i32` time, open, high, low and close as `f64`, and an `i64` volume.
/// A short tail is ignored.
pub fn parse_candles(body: &[u8]) -> Vec<Candle> {
    let mut out = Vec::new();
    let mut o = 0;
    while o + 48 <= body.len() {
        out.push(Candle {
            time: i32::from_le_bytes(body[o..o + 4].try_into().unwrap()) as i64,
            open: f64_at(&body[o + 4..]),
            high: f64_at(&body[o + 12..]),
            low: f64_at(&body[o + 20..]),
            close: f64_at(&body[o + 28..]),
            volume: i64_at(&body[o + 36..]) as f64,
        });
        o += 48;
    }
    out
}

/// Decodes a `CMD_TRADE_EVENT` push: the outcome of a submitted trade.
///
/// The body is the echoed operation ([`OP_SIZE`](crate::protocol::OP_SIZE)
/// bytes after a 4-byte prefix) followed by the result. Returns
/// `(retcode, deal, order, volume, price, lots)`, where `volume` is the raw
/// wire volume and `lots` is that volume divided by
/// [`LOT_MULTIPLIER`]. Returns `None` if the
/// body is too short to hold the result.
pub fn parse_trade_event(body: &[u8]) -> Option<(u32, i64, i64, i64, f64, f64)> {
    let ap = 4 + crate::protocol::OP_SIZE;
    if body.len() < ap + 36 {
        return None;
    }
    let retcode = u32_at(&body[ap..]);
    let deal = i64_at(&body[ap + 4..]);
    let order = i64_at(&body[ap + 12..]);
    let volume = i64_at(&body[ap + 20..]);
    let price = f64_at(&body[ap + 28..]);
    Some((
        retcode,
        deal,
        order,
        volume,
        price,
        volume as f64 / LOT_MULTIPLIER,
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn book_updates_add_and_remove_orders_and_close_positions() {
        let mut order = vec![0u8; ORDER_REC_SIZE];
        order[0..8].copy_from_slice(&42i64.to_le_bytes());
        order[72..72 + 12].copy_from_slice(&utf16_le("XAUUSD", 12));
        order[148..152].copy_from_slice(&2u32.to_le_bytes());
        order[164..172].copy_from_slice(&2000.5f64.to_le_bytes());
        order[212..220].copy_from_slice(&1_000_000u64.to_le_bytes());
        order[240..240 + 10].copy_from_slice(&utf16_le("gd:x", 10));
        let item = |action: u32| {
            let mut v = 0u32.to_le_bytes().to_vec();
            v.extend(0u32.to_le_bytes());
            v.extend(action.to_le_bytes());
            v.extend(&order);
            v
        };
        let mut body = item(0);
        body.extend(item(2));
        let got = parse_book_updates(&body);
        match &got[..] {
            [
                BookUpdate::Order {
                    order: a,
                    removed: false,
                },
                BookUpdate::Order {
                    order: b,
                    removed: true,
                },
            ] => {
                assert_eq!(
                    (
                        a.ticket,
                        a.symbol.as_str(),
                        a.price,
                        a.volume,
                        a.comment.as_str(),
                        b.ticket
                    ),
                    (42, "XAUUSD", 2000.5, 0.01, "gd:x", 42)
                );
            }
            other => panic!("{other:?}"),
        }
        let mut deal = 2u32.to_le_bytes().to_vec();
        deal.extend(0u32.to_le_bytes());
        deal.extend(1u32.to_le_bytes());
        deal.extend(vec![0u8; DEAL_REC_SIZE]);
        let mut pos = vec![0u8; pos_size()];
        pos[0..8].copy_from_slice(&7i64.to_le_bytes());
        deal.extend(&pos);
        deal.extend(vec![0u8; 40]);
        deal.extend(0u32.to_le_bytes());
        deal.extend(0u32.to_le_bytes());
        match &parse_book_updates(&deal)[..] {
            [BookUpdate::Position(p)] => assert_eq!(
                (p.ticket, p.volume),
                (7, 0.0),
                "a closed position arrives with volume 0"
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_mixed_book_push_reads_each_item_kind_and_post_deal_balance() {
        let mut order = vec![0; ORDER_REC_SIZE];
        order[..8].copy_from_slice(&42i64.to_le_bytes());
        let mut body = [0u32.to_le_bytes(), 0u32.to_le_bytes(), 2u32.to_le_bytes()].concat();
        body.extend(order);
        body.extend([2u32.to_le_bytes(), 0u32.to_le_bytes(), 0u32.to_le_bytes()].concat());
        body.extend(vec![0; DEAL_REC_SIZE]);
        let mut position = vec![0; pos_size()];
        position[..8].copy_from_slice(&7i64.to_le_bytes());
        body.extend(position);
        body.extend(1234.56f64.to_le_bytes());
        body.extend(12.0f64.to_le_bytes());
        body.extend(vec![0; 24]);
        body.extend(0u32.to_le_bytes());
        body.extend(0u32.to_le_bytes());
        match parse_book_updates(&body).as_slice() {
            [
                BookUpdate::Order {
                    order,
                    removed: true,
                },
                BookUpdate::Balance { balance, credit },
                BookUpdate::Position(position),
            ] => {
                assert_eq!(order.ticket, 42);
                assert_eq!((*balance, *credit), (1234.56, 12.0));
                assert_eq!((position.ticket, position.volume), (7, 0.0));
            }
            updates => panic!("incorrect mixed book update: {updates:?}"),
        }
    }

    use super::*;
    use crate::protocol::utf16_le;

    struct D {
        ticket: i64,
        position: i64,
        time: i64,
        symbol: &'static str,
        kind: u32,
        entry: u32,
        comment: &'static str,
    }

    /// One synthetic record laid out field by field from the deal schema, with
    /// a distinct value in every slot so a misread offset shows.
    fn deal_record(d: &D) -> Vec<u8> {
        let mut r = Vec::new();
        r.extend(d.ticket.to_le_bytes());
        r.extend(utf16_le("ext", 64));
        r.extend((d.ticket + 1).to_le_bytes()); // order
        r.extend(d.time.to_le_bytes());
        r.extend(utf16_le(d.symbol, 64));
        r.extend(d.kind.to_le_bytes());
        r.extend(d.entry.to_le_bytes());
        for v in [2650.5f64, 2649.0, 2600.0, 2700.0] {
            r.extend(v.to_le_bytes()); // price, position price, sl, tp
        }
        r.extend(2_000_000u64.to_le_bytes()); // 0.02 lots
        for v in [12.34f64, 1.25, 0.8, -0.7, -1.25] {
            r.extend(v.to_le_bytes()); // profit, rates, commission, swap
        }
        r.extend(424242i64.to_le_bytes()); // magic
        r.extend(d.position.to_le_bytes());
        r.extend(utf16_le(d.comment, 64));
        r.extend(100.0f64.to_le_bytes()); // contract size
        for v in [5u32, 2, 2, 250, 0] {
            r.extend(v.to_le_bytes()); // .., money digits, milliseconds, ..
        }
        r.extend(0.0f64.to_le_bytes());
        assert_eq!(r.len(), DEAL_REC_SIZE);
        r
    }

    fn reply(deals: &[D], trailing_orders: usize) -> Vec<u8> {
        let mut body = (deals.len() as u32).to_le_bytes().to_vec();
        for d in deals {
            body.extend(deal_record(d));
        }
        // Order history follows the deals in the same reply.
        body.extend((trailing_orders as u32).to_le_bytes());
        body.extend(vec![0x5a; trailing_orders * ORDER_REC_SIZE]);
        body
    }

    fn two() -> [D; 2] {
        [
            D {
                ticket: 1001,
                position: 1002,
                time: 1_758_800_000,
                symbol: "XAUUSD",
                kind: 0,
                entry: ENTRY_IN,
                comment: "first",
            },
            D {
                ticket: 2002,
                position: 1002,
                time: 1_758_803_600,
                symbol: "XAUUSD",
                kind: 1,
                entry: ENTRY_OUT_BY,
                comment: "second",
            },
        ]
    }

    #[test]
    fn every_deal_is_read_from_its_own_record_with_entry_and_position() {
        let deals = parse_deals(&reply(&two(), 0));
        assert_eq!(deals.len(), 2);
        let (a, b) = (&deals[0], &deals[1]);
        assert_eq!(
            (a.ticket, a.order, a.position, a.time, a.symbol.as_str()),
            (1001, 1002, 1002, 1_758_800_000, "XAUUSD")
        );
        assert_eq!(
            (a.kind, a.entry, a.magic, a.time_ms),
            (0, ENTRY_IN, 424242, 1_758_800_000_250)
        );
        assert_eq!(
            (a.price, a.sl, a.tp, a.volume),
            (2650.5, 2600.0, 2700.0, 0.02)
        );
        assert_eq!(
            (a.profit, a.commission, a.swap, a.contract_size),
            (12.34, -0.7, -1.25, 100.0)
        );
        assert_eq!(a.comment, "first");
        // The second record is where a wrong stride shows.
        assert_eq!(
            (b.ticket, b.position, b.time, b.kind, b.entry),
            (2002, 1002, 1_758_803_600, 1, ENTRY_OUT_BY)
        );
        assert_eq!(b.comment, "second");
    }

    #[test]
    fn order_history_after_the_deals_does_not_change_the_stride() {
        // 2 deals and 3 orders: 4 + 712 + 4 + 1068 bytes divide into two
        // 892-byte "records", the shape that fooled the old walk.
        let deals = parse_deals(&reply(&two(), 3));
        assert_eq!(
            deals.iter().map(|d| d.ticket).collect::<Vec<_>>(),
            vec![1001, 2002]
        );
        assert_eq!(deals[1].entry, ENTRY_OUT_BY);
    }

    #[test]
    fn a_short_or_empty_deal_reply_yields_what_is_whole() {
        assert!(parse_deals(&[]).is_empty());
        assert!(parse_deals(&0u32.to_le_bytes()).is_empty());
        let mut body = 2u32.to_le_bytes().to_vec();
        body.extend(deal_record(&two()[0]));
        body.extend([0u8; 100]);
        assert_eq!(parse_deals(&body).len(), 1);
    }

    fn info_record(
        name: &str,
        id: u32,
        digits: u32,
        contract: f64,
        calc: u32,
        profit_ccy: &str,
    ) -> Vec<u8> {
        let mut r = vec![0u8; SYMBOL_INFO_REC_SIZE];
        r[..64].copy_from_slice(&utf16_le(name, 64));
        r[1276..1308].copy_from_slice(&utf16_le("XAU", 32));
        r[1308..1340].copy_from_slice(&utf16_le(profit_ccy, 32));
        r[1340..1372].copy_from_slice(&utf16_le("XAU", 32));
        r[1392..1396].copy_from_slice(&digits.to_le_bytes());
        r[1396..1404].copy_from_slice(&10f64.powi(-(digits as i32)).to_le_bytes());
        r[1412..1416].copy_from_slice(&id.to_le_bytes());
        r[1440..1448].copy_from_slice(&0.5f64.to_le_bytes());
        r[1448..1456].copy_from_slice(&0.25f64.to_le_bytes());
        r[1456..1464].copy_from_slice(&contract.to_le_bytes());
        r[1468..1472].copy_from_slice(&calc.to_le_bytes());
        for (at, v) in [(1800, 4u32), (1804, 20), (1808, 3), (1812, 2), (1816, 2)] {
            r[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (at, lots) in [(1872, 0.01f64), (1880, 100.0), (1888, 0.02)] {
            r[at..at + 8].copy_from_slice(&((lots * LOT_MULTIPLIER) as u64).to_le_bytes());
        }
        r
    }

    #[test]
    fn a_full_specification_carries_sizing_fields() {
        let mut body = 2u32.to_le_bytes().to_vec();
        body.extend(info_record("XAUUSD", 96, 2, 100.0, 4, "USD"));
        body.extend(info_record("EURUSD", 1, 5, 100_000.0, 0, "USD"));
        let v = parse_symbol_info(&body);
        assert_eq!(v.len(), 2);
        let x = &v[0];
        assert!(x.full);
        assert_eq!(
            (x.name.as_str(), x.id, x.digits, x.point),
            ("XAUUSD", 96, 2, 0.01)
        );
        assert_eq!(
            (x.contract_size, x.tick_value, x.tick_size, x.calc_mode),
            (100.0, 0.5, 0.25, 4)
        );
        assert_eq!(
            (x.min_volume, x.max_volume, x.volume_step),
            (0.01, 100.0, 0.02)
        );
        assert_eq!(
            (
                x.trade_mode,
                x.stops_level,
                x.freeze_level,
                x.execution_mode,
                x.filling_flags
            ),
            (4, 20, 3, 2, 2)
        );
        assert_eq!(
            (
                x.base_currency.as_str(),
                x.profit_currency.as_str(),
                x.margin_currency.as_str()
            ),
            ("XAU", "USD", "XAU")
        );
        assert_eq!(
            (v[1].name.as_str(), v[1].contract_size, v[1].digits),
            ("EURUSD", 100_000.0, 5)
        );
    }

    #[test]
    fn the_symbol_list_alone_is_not_a_full_specification() {
        let mut raw = 1u32.to_le_bytes().to_vec();
        let mut rec = vec![0u8; SYMBOL_LIST_REC_SIZE];
        rec[..64].copy_from_slice(&utf16_le("USDX", 64));
        rec[192..196].copy_from_slice(&3u32.to_le_bytes());
        rec[196..200].copy_from_slice(&94u32.to_le_bytes());
        rec[456..460].copy_from_slice(&2u32.to_le_bytes());
        raw.extend(rec);
        let s = &parse_symbol_list(&raw)["USDX"];
        assert_eq!((s.id, s.digits, s.calc_mode, s.point), (94, 3, 2, 0.001));
        assert!(!s.full);
        assert_eq!(
            (s.contract_size, s.min_volume, s.volume_step, s.tick_value),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn tick_stats_give_the_last_quote_with_its_server_time() {
        let mut symbols = HashMap::new();
        symbols.insert(
            "USDX".to_string(),
            Symbol {
                name: "USDX".into(),
                id: 94,
                digits: 3,
                ..Default::default()
            },
        );
        let mut r = vec![0u8; TICK_STATS_REC_SIZE];
        r[..4].copy_from_slice(&94u32.to_le_bytes());
        r[20..28].copy_from_slice(&101250.0f64.to_le_bytes());
        r[44..52].copy_from_slice(&101285.0f64.to_le_bytes());
        r[208..216].copy_from_slice(&1_700_000_000_123i64.to_le_bytes());
        let mut unknown = r.clone();
        unknown[..4].copy_from_slice(&7u32.to_le_bytes());
        r.extend(unknown);
        let q = parse_tick_stats(&r, &symbols);
        assert_eq!(q.len(), 1);
        assert_eq!(
            (q[0].symbol.as_str(), q[0].bid, q[0].ask, q[0].time_ms),
            ("USDX", 101.25, 101.285, 1_700_000_000_123)
        );
    }

    #[test]
    fn the_account_frame_gives_the_server_time_zone() {
        let mut body = vec![0u8; 800];
        body[9..17].copy_from_slice(&155.16f64.to_le_bytes());
        body[739..743].copy_from_slice(&10800i32.to_le_bytes());
        body[752..760].copy_from_slice(&50.0f64.to_le_bytes());
        let a = parse_account(&body, 1, "Example-Demo");
        assert_eq!(
            (
                a.balance,
                a.equity,
                a.timezone_shift_seconds,
                a.daylight_mode
            ),
            (155.16, 155.16, 10800, 0)
        );
        assert_eq!(a.server, "Example-Demo");
    }
}

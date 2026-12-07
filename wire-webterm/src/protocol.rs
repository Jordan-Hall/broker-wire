//! Web-terminal wire format and trade record.
//!
//! A frame on the socket is an 8-byte header followed by an AES-256-CBC
//! ciphertext (see [`crate::crypto`]). The header is the ciphertext length as
//! a little-endian `u32`, then the constant `1` as a little-endian `u32`
//! ([`pack_wire`]). The plaintext of a request is a 4-byte header (two random
//! tag bytes and the little-endian `u16` command id) followed by the command
//! payload ([`build_command`]); a response starts with a 5-byte header (tag,
//! command id, result code) followed by the body ([`parse_response`]).
//!
//! All multi-byte integers and floats are little-endian. Text fields are
//! fixed-width UTF-16LE, zero padded ([`utf16_le`], [`from_utf16_le`]).

use rand::Rng;

/// Command id: session authentication, sent under [`crate::crypto::STATIC_KEY`].
/// The answer carries the per-session key at body bytes `66..98`.
pub const CMD_AUTH: u16 = 0;
/// Command id: account frame (balance, equity, currency, server, leverage,
/// server time-zone shift).
pub const CMD_ACCOUNT: u16 = 3;
/// Command id: positions and pending orders as they were at login.
pub const CMD_POSITIONS: u16 = 4;
/// Command id: deal history for a `u32` `from` and `u32` `to` (server-clock seconds).
pub const CMD_DEALS: u16 = 5;
/// Command id: quote subscription, a `u32` count then that many `u32` symbol ids.
pub const CMD_SUBSCRIBE: u16 = 7;
/// Command id (push): changes to the account's orders, positions and balance.
pub const CMD_TRADE_UPDATES: u16 = 10;
/// Command id (push): streamed quotes, [`QUOTE_SIZE`] bytes per record.
pub const CMD_QUOTES: u16 = 8;
/// Command id: candle history for a symbol, timeframe and time range
/// (see [`pack_rates_req`]).
pub const CMD_RATES: u16 = 11;
/// Command id: submit a trade operation ([`OP_SIZE`] bytes, see [`pack_op`]).
/// The immediate answer only acknowledges receipt; the outcome follows as
/// [`CMD_TRADE_EVENT`].
pub const CMD_TRADE: u16 = 12;
/// Pushed after a subscription: last bid/ask and session statistics per symbol.
pub const CMD_TICK_STATS: u16 = 17;
/// Full symbol specifications for a u32 count and that many symbol ids.
pub const CMD_SYMBOL_INFO: u16 = 18;
/// Command id (push): the result of a trade operation, echoing the operation
/// followed by its retcode, deal, order and price.
pub const CMD_TRADE_EVENT: u16 = 19;
/// Command id: account login (see [`pack_login`]), sent under the session key.
pub const CMD_LOGIN: u16 = 28;
/// Command id: the zlib-compressed symbol list.
pub const CMD_SYMBOLS: u16 = 34;
/// Command id: keep-alive; the client sends it periodically.
pub const CMD_HEARTBEAT: u16 = 51;

/// Trade action: deal at market execution (also the action code used when a
/// symbol's specification is not known yet). Actions `1..=4` are deal actions
/// chosen from the symbol's execution mode (request, instant, market,
/// exchange).
pub const TRADE_MARKET: u32 = 3;
/// Trade action: place a pending order.
pub const TRADE_PENDING: u32 = 5;
/// Trade action: modify the stop-loss and take-profit of a position.
pub const TRADE_MODIFY: u32 = 6;
/// Trade action: modify the price, stops or expiration of a pending order.
pub const TRADE_MODIFY_ORDER: u32 = 7;
/// Trade action: cancel a pending order.
pub const TRADE_CANCEL: u32 = 8;
/// Order type code: buy.
pub const TYPE_BUY: u32 = 0;
/// Order type code: sell.
pub const TYPE_SELL: u32 = 1;
/// Filling policy: fill or kill.
pub const FILL_FOK: u32 = 0;
/// Filling policy: return (the remainder stays as an order).
pub const FILL_RETURN: u32 = 2;
/// Order expiration type: good till cancelled.
pub const TIME_GTC: u32 = 0;
/// Multiplier between lots and the integer volume units on the wire.
pub const LOT_MULTIPLIER: f64 = 100_000_000.0;
/// Size in bytes of a trade operation record built by [`pack_op`].
pub const OP_SIZE: usize = 248;
/// Size in bytes of the login payload built by [`pack_login`].
pub const LOGIN_SIZE: usize = 912;
/// Size in bytes of one streamed quote record in a [`CMD_QUOTES`] push.
pub const QUOTE_SIZE: usize = 50;
/// Size in bytes of one pending-order record.
pub const ORDER_REC_SIZE: usize = 356;

/// Wraps an encrypted payload in the 8-byte wire header: its length as a
/// little-endian `u32`, then the constant `1` as a little-endian `u32`.
pub fn pack_wire(encrypted: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + encrypted.len());
    out.extend_from_slice(&(encrypted.len() as u32).to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(encrypted);
    out
}

/// Builds the plaintext of a request: two random tag bytes, the command id
/// (little-endian `u16`) and then `payload`. Encrypt the result and pass it to
/// [`pack_wire`] to obtain a socket frame.
pub fn build_command(cmd_id: u16, payload: &[u8]) -> Vec<u8> {
    let mut rng = rand::thread_rng();
    let mut cmd = vec![0u8; 4 + payload.len()];
    cmd[0] = rng.r#gen();
    cmd[1] = rng.r#gen();
    cmd[2..4].copy_from_slice(&cmd_id.to_le_bytes());
    cmd[4..].copy_from_slice(payload);
    cmd
}

/// A decoded response or push frame.
#[derive(Debug, Clone)]
pub struct Frame {
    /// The two tag bytes of the frame header. Answers are matched to requests
    /// by [`cmd_id`](Self::cmd_id), not by tag.
    pub tag: u16,
    /// The command this frame answers or pushes (one of the `CMD_*` constants).
    pub cmd_id: u16,
    /// The gateway's result code; `0` means success.
    pub res_code: u8,
    /// The command-specific body that follows the 5-byte header.
    pub body: Vec<u8>,
}

/// Splits a decrypted response into a [`Frame`].
///
/// Returns `None` when `data` is shorter than the 5-byte header.
pub fn parse_response(data: &[u8]) -> Option<Frame> {
    if data.len() < 5 {
        return None;
    }
    Some(Frame {
        tag: u16::from_le_bytes([data[0], data[1]]),
        cmd_id: u16::from_le_bytes([data[2], data[3]]),
        res_code: data[4],
        body: data[5..].to_vec(),
    })
}

/// Encodes `s` as UTF-16LE into a zero-padded buffer of exactly `width` bytes.
///
/// Characters that do not fit are dropped, so overlong text is truncated
/// (a surrogate pair may be cut at the boundary).
pub fn utf16_le(s: &str, width: usize) -> Vec<u8> {
    let mut out = vec![0u8; width];
    for (i, unit) in s.encode_utf16().enumerate() {
        let o = i * 2;
        if o + 1 >= width {
            break;
        }
        out[o] = (unit & 0xff) as u8;
        out[o + 1] = (unit >> 8) as u8;
    }
    out
}

/// Decodes a fixed-width UTF-16LE field, stopping at the first NUL unit.
/// Invalid sequences become U+FFFD; a trailing odd byte is ignored.
pub fn from_utf16_le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// Builds the [`LOGIN_SIZE`]-byte account-login payload.
///
/// The password and server name are written as UTF-16LE into their fixed
/// fields and silently truncated if they do not fit; use
/// [`WireSession::login_request`](crate::wire_session::WireSession::login_request)
/// to have over-long values rejected instead. The returned buffer contains the
/// password, so zeroize it once sent if that matters to you.
pub fn pack_login(login: u64, password: &str, server: &str) -> Vec<u8> {
    let mut pl = vec![0u8; LOGIN_SIZE];
    let pw = utf16_le(
        password,
        (password.encode_utf16().count() * 2).min(LOGIN_SIZE.saturating_sub(4)),
    );
    let n = pw.len().min(LOGIN_SIZE - 4);
    pl[4..4 + n].copy_from_slice(&pw[..n]);
    let ip = utf16_le(server, 256);
    let chars = server.encode_utf16().count() as u32;
    pl[476..480].copy_from_slice(&chars.to_le_bytes());
    let ipn = ip.len().min(LOGIN_SIZE - 480);
    pl[480..480 + ipn].copy_from_slice(&ip[..ipn]);
    pl[736..744].copy_from_slice(&login.to_le_bytes());
    pl
}

/// Builds a [`OP_SIZE`]-byte trade operation record for [`CMD_TRADE`].
///
/// * `symbol`: instrument name (truncated to the 32-character field).
/// * `action_id`: caller-chosen request id, echoed back in the result event;
///   it is how the result is matched to the request.
/// * `trade_action`: one of `TRADE_*`, or `1..=4` for deal actions selected
///   from the symbol's execution mode.
/// * `volume_lots`: volume in lots (scaled by [`LOT_MULTIPLIER`]).
/// * `digits`: price digits of the symbol.
/// * `trade_type`: order type code (`TYPE_BUY`, `TYPE_SELL`, or a pending
///   order type code).
/// * `price`, `sl`, `tp`: order price, stop-loss and take-profit; `0.0` for
///   "none" on the stops.
/// * `trade_order`: ticket of the order acted on, or `0`.
/// * `type_filling`: filling policy (`FILL_*` or the immediate-or-cancel
///   code `1`).
/// * `comment`: order comment (truncated to the 32-character field).
/// * `trade_position`: ticket of the position acted on, or `0`.
/// * `price_trigger`: stop-limit trigger price, or `0.0`.
/// * `price_deviation`: maximum price deviation in points.
#[allow(clippy::too_many_arguments)]
pub fn pack_op(
    symbol: &str,
    action_id: u32,
    trade_action: u32,
    volume_lots: f64,
    digits: u32,
    trade_type: u32,
    price: f64,
    sl: f64,
    tp: f64,
    trade_order: u64,
    type_filling: u32,
    comment: &str,
    trade_position: u64,
    price_trigger: f64,
    price_deviation: u32,
) -> Vec<u8> {
    let mut op = vec![0u8; OP_SIZE];
    op[0..4].copy_from_slice(&action_id.to_le_bytes());
    op[4..8].copy_from_slice(&trade_action.to_le_bytes());
    let sym = utf16_le(symbol, 64);
    op[8..72].copy_from_slice(&sym);
    let volume = (volume_lots * LOT_MULTIPLIER) as u64;
    op[72..80].copy_from_slice(&volume.to_le_bytes());
    op[80..84].copy_from_slice(&digits.to_le_bytes());
    op[84..92].copy_from_slice(&trade_order.to_le_bytes());
    op[92..96].copy_from_slice(&trade_type.to_le_bytes());
    op[96..100].copy_from_slice(&type_filling.to_le_bytes());
    op[100..104].copy_from_slice(&TIME_GTC.to_le_bytes());
    let type_flags: u32 = match trade_action {
        1..=4 if trade_position != 0 => 3,
        1..=5 => 2,
        _ => 0,
    };
    op[104..108].copy_from_slice(&type_flags.to_le_bytes());
    op[112..120].copy_from_slice(&price.to_le_bytes());
    op[120..128].copy_from_slice(&price_trigger.to_le_bytes());
    op[128..136].copy_from_slice(&sl.to_le_bytes());
    op[136..144].copy_from_slice(&tp.to_le_bytes());
    op[144..148].copy_from_slice(&price_deviation.to_le_bytes());
    let cmt = utf16_le(comment, 64);
    op[164..228].copy_from_slice(&cmt);
    op[228..236].copy_from_slice(&trade_position.to_le_bytes());
    op
}

/// Sets the expiration type and expiration time of an operation built by
/// [`pack_op`], to preserve the broker's expiration policy when modifying or
/// cancelling an order.
///
/// # Panics
///
/// Panics if `op` is shorter than [`OP_SIZE`] bytes.
pub fn set_op_expiration(op: &mut [u8], time_type: u32, time: u32) {
    op[100..104].copy_from_slice(&time_type.to_le_bytes());
    op[244..248].copy_from_slice(&time.to_le_bytes());
}

/// Maps a timeframe name (`"M1"`, `"M5"`, `"M15"`, `"M30"`, `"H1"`, `"H4"`,
/// `"D1"`) to its wire code. Unknown names map to the `M5` code.
pub fn tf_wire(tf: &str) -> u16 {
    match tf {
        "M1" => 1,
        "M5" => 5,
        "M15" => 15,
        "M30" => 30,
        "H1" => 16385,
        "H4" => 16388,
        "D1" => 16408,
        _ => 5,
    }
}

/// Builds the 74-byte payload of a [`CMD_RATES`] candle request: the symbol,
/// the timeframe code from [`tf_wire`], and the `from`/`to` times in
/// server-clock seconds.
pub fn pack_rates_req(symbol: &str, tf: &str, from_sec: i32, to_sec: i32) -> Vec<u8> {
    let mut pl = vec![0u8; 74];
    let sym = utf16_le(symbol, 64);
    pl[0..64].copy_from_slice(&sym);
    pl[64..66].copy_from_slice(&tf_wire(tf).to_le_bytes());
    pl[66..70].copy_from_slice(&from_sec.to_le_bytes());
    pl[70..74].copy_from_slice(&to_sec.to_le_bytes());
    pl
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_layout() {
        let pl = pack_login(12345678, "secret", "ExampleBroker-Demo");
        assert_eq!(pl.len(), 912);
        assert_eq!(
            u64::from_le_bytes(pl[736..744].try_into().unwrap()),
            12345678
        );
        assert_eq!(
            u32::from_le_bytes(pl[476..480].try_into().unwrap()),
            "ExampleBroker-Demo".encode_utf16().count() as u32
        );
    }

    #[test]
    fn op_size() {
        let op = pack_op(
            "XAUUSD",
            1,
            TRADE_MARKET,
            0.01,
            2,
            TYPE_BUY,
            2000.0,
            1990.0,
            2010.0,
            0,
            FILL_FOK,
            "gd",
            0,
            0.0,
            30,
        );
        assert_eq!(op.len(), 248);
    }
}

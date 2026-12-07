//! Fixed broker records for modern servers. Offsets are local to each record.

use crate::error::{ProtocolError, Result};

pub(crate) struct Record<'a>(&'a [u8]);

impl<'a> Record<'a> {
    pub(crate) fn new(bytes: &'a [u8], size: usize) -> Result<Self> {
        if bytes.len() != size {
            return Err(ProtocolError::new(format!(
                "record length {}, expected {size}",
                bytes.len()
            )));
        }
        Ok(Self(bytes))
    }
    pub(crate) fn i32(&self, at: usize) -> i32 {
        i32::from_le_bytes(self.0[at..at + 4].try_into().unwrap())
    }
    pub(crate) fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.0[at..at + 8].try_into().unwrap())
    }
    pub(crate) fn i64(&self, at: usize) -> i64 {
        self.u64(at) as i64
    }
    pub(crate) fn f64(&self, at: usize) -> f64 {
        f64::from_bits(self.u64(at))
    }
    pub(crate) fn text(&self, at: usize, size: usize) -> String {
        let iter = self.0[at..at + size]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair))
            .take_while(|&v| v != 0);
        if size <= 128 {
            let mut stack = [0u16; 64];
            let mut len = 0usize;
            for unit in iter {
                stack[len] = unit;
                len += 1;
            }
            String::from_utf16_lossy(&stack[..len])
        } else {
            char::decode_utf16(iter)
                .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        }
    }
}

/// Account terms from the fixed 4228-byte account-terms record.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountTerms {
    /// Deposit currency code.
    pub currency: String,
    /// Decimal digits of the deposit currency.
    pub currency_digits: i32,
    /// Accounting method code as sent by the broker.
    pub accounting_method: i32,
    /// Margin mode code as sent by the broker.
    pub margin_mode: i32,
}

impl AccountTerms {
    /// Parse the 4228-byte account-terms record.
    ///
    /// All integers and floats are little-endian; text is UTF-16LE up to the
    /// first NUL.
    ///
    /// # Errors
    ///
    /// Returns an error if `bytes` is not exactly 4228 bytes long.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let r = Record::new(bytes, 4228)?;
        Ok(Self {
            currency: r.text(3080, 64),
            currency_digits: r.i32(3144),
            accounting_method: r.i32(3552),
            margin_mode: r.i32(3564),
        })
    }
}

/// A tradable symbol, combined from a 1952-byte symbol-info record and a
/// 1228-byte symbol-group record.
///
/// Volumes are integer units of 1e-8 lot (so `100_000_000` is one lot).
#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    /// Broker symbol id, as used in quote and trade messages.
    pub id: i32,
    /// Symbol name.
    pub name: String,
    /// Price decimal digits (validated to 0..=12 at parse time).
    pub digits: i32,
    /// Smallest price increment.
    pub point: f64,
    /// Contract size.
    pub contract_size: f64,
    /// Minimum price change used for tick value.
    pub tick_size: f64,
    /// Broker-reported value of one tick.
    pub tick_value: f64,
    /// Profit currency code.
    pub profit_currency: String,
    /// Base currency code.
    pub base_currency: String,
    /// Margin currency code.
    pub margin_currency: String,
    /// Calculation mode code as sent by the broker.
    pub calculation_mode: i32,
    /// Execution mode code as sent by the broker.
    pub execution_mode: i32,
    /// Trade mode code as sent by the broker.
    pub trade_mode: i32,
    /// Allowed order-filling mode flags.
    pub filling_flags: i32,
    /// Allowed order-type flags.
    pub order_flags: i32,
    /// Minimum order volume, in 1e-8 lot units.
    pub volume_min: u64,
    /// Maximum order volume, in 1e-8 lot units.
    pub volume_max: u64,
    /// Volume step, in 1e-8 lot units.
    pub volume_step: u64,
    /// Minimum stop distance level, as sent by the broker.
    pub stops_level: i32,
    /// Freeze level, as sent by the broker.
    pub freeze_level: i32,
    /// Initial margin requirement.
    pub initial_margin: f64,
    /// Maintenance margin requirement.
    pub maintenance_margin: f64,
    /// Eight margin rate values, in record order.
    pub margin_rates: [f64; 8],
    /// Eight maintenance margin rate values, in record order.
    pub maintenance_margin_rates: [f64; 8],
    /// Order expiration mode flags.
    pub expiration_flags: i32,
    /// Margin flags.
    pub margin_flags: u32,
    /// Margin charged for hedged positions.
    pub hedged_margin: f64,
    /// How the swap is quoted: 0 off, 1 points, 2 base currency, 3 margin
    /// currency, 4 deposit currency, 5 and 6 a yearly percent (current or
    /// open price), 7 and 8 reopening.
    pub swap_mode: i32,
    /// Swap per lot per night held long and short, in `swap_mode`'s unit.
    pub swap_long: f64,
    /// Swap per lot per night held short, in `swap_mode`'s unit.
    pub swap_short: f64,
    /// Days in the year for the percent modes (360 or 365).
    pub swap_year_days: i32,
    /// How many nights each rollover charges, Sunday first (0..=6):
    /// 1 on most weekdays, 3 on the triple day, 0 at weekends.
    pub swap_rates: [f64; 7],
}

impl Symbol {
    /// The weekday (0 Sunday) whose rollover charges the most nights, the
    /// triple-swap day; `None` when every day charges the same.
    pub fn triple_swap_day(&self) -> Option<usize> {
        let most = self.swap_rates.iter().cloned().fold(0.0, f64::max);
        if self.swap_rates.iter().all(|r| *r == most) || most <= 1.0 {
            return None;
        }
        self.swap_rates.iter().position(|r| *r == most)
    }

    /// Build a symbol from its info record and group record.
    ///
    /// # Errors
    ///
    /// Returns an error if `info` is not exactly 1952 bytes, `group` is not
    /// exactly 1228 bytes, or the digits value is outside 0..=12.
    pub fn parse(info: &[u8], group: &[u8]) -> Result<Self> {
        let r = Record::new(info, 1952)?;
        let g = Record::new(group, 1228)?;
        let digits = r.i32(1424);
        if !(0..=12).contains(&digits) {
            return Err(ProtocolError::new("invalid symbol digits"));
        }
        Ok(Self {
            id: r.i32(1444),
            name: r.text(8, 64),
            digits,
            point: r.f64(1428),
            contract_size: r.f64(1648),
            tick_size: r.f64(1640),
            tick_value: r.f64(1632),
            base_currency: r.text(1288, 32),
            profit_currency: r.text(1320, 32),
            margin_currency: r.text(1352, 32),
            calculation_mode: r.i32(1660),
            execution_mode: g.i32(316),
            trade_mode: g.i32(304),
            filling_flags: g.i32(320),
            order_flags: g.i32(328),
            volume_min: g.u64(744),
            volume_max: g.u64(752),
            volume_step: g.u64(760),
            stops_level: g.i32(308),
            freeze_level: g.i32(312),
            initial_margin: g.f64(836),
            maintenance_margin: g.f64(844),
            margin_rates: std::array::from_fn(|i| g.f64(852 + 8 * i)),
            maintenance_margin_rates: std::array::from_fn(|i| g.f64(916 + 8 * i)),
            expiration_flags: g.i32(324),
            margin_flags: g.i32(832) as u32,
            hedged_margin: g.f64(988),
            swap_mode: g.i32(1044),
            swap_long: g.f64(1048),
            swap_short: g.f64(1056),
            swap_year_days: g.i32(1068),
            swap_rates: std::array::from_fn(|i| g.f64(1108 + 8 * i)),
        })
    }
}

/// An order from a 636-byte order record. Volumes are in 1e-8 lot units and
/// times are seconds on the broker-reported clock.
#[derive(Debug, Clone, PartialEq)]
pub struct Order {
    /// Order ticket.
    pub ticket: u64,
    /// Symbol name.
    pub symbol: String,
    /// Order type code as sent by the broker.
    pub kind: i32,
    /// Order state code as sent by the broker.
    pub state: i32,
    /// Setup time.
    pub time: i64,
    /// History stamp (unsigned value from the record).
    pub history_stamp: u64,
    /// Execution or cancellation time; 0 while the order is live.
    pub time_done: i64,
    /// Expiration time.
    pub expiration: i64,
    /// Order price.
    pub price: f64,
    /// Limit price for stop-limit orders.
    pub stop_limit: f64,
    /// Stop-loss price.
    pub sl: f64,
    /// Take-profit price.
    pub tp: f64,
    /// Remaining volume, in 1e-8 lot units.
    pub volume: u64,
    /// Initial volume, in 1e-8 lot units.
    pub volume_initial: u64,
    /// Magic number (expert/client tag).
    pub magic: i64,
    /// Order comment.
    pub comment: String,
}

impl Order {
    /// Parse a 636-byte order record.
    ///
    /// # Errors
    ///
    /// Returns an error if `bytes` is not exactly 636 bytes long.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let r = Record::new(bytes, 636)?;
        Ok(Self {
            ticket: r.u64(0),
            symbol: r.text(88, 64),
            kind: r.i32(184),
            state: r.i32(268),
            time: r.i64(160),
            history_stamp: r.u64(152),
            time_done: r.i64(176),
            expiration: r.i64(168),
            price: r.f64(212),
            stop_limit: r.f64(220),
            sl: r.f64(236),
            tp: r.f64(244),
            volume: r.u64(260),
            volume_initial: r.u64(252),
            magic: r.i64(272),
            comment: r.text(288, 64),
        })
    }
}

/// The same record carries positions in synchronization and executions in history.
/// Its enclosing message determines which meaning applies. Parsed from a
/// 672-byte record; volumes are in 1e-8 lot units.
#[derive(Debug, Clone, PartialEq)]
pub struct Deal {
    /// Deal (or position) ticket.
    pub ticket: u64,
    /// Order ticket that produced the record.
    pub order: u64,
    /// Position identifier.
    pub position: u64,
    /// Symbol name.
    pub symbol: String,
    /// Type or direction code as sent by the broker.
    pub kind: i32,
    /// Entry code (in, out, ...) as sent by the broker.
    pub entry: i32,
    /// Time in seconds on the broker-reported clock.
    pub time: i64,
    /// Time in milliseconds as stored in the record.
    pub time_ms: i64,
    /// Position entry price in current state; execution price in deal history.
    pub price_open: f64,
    /// Current price in a position record; price field in a deal record.
    pub price: f64,
    /// Stop-loss price.
    pub sl: f64,
    /// Take-profit price.
    pub tp: f64,
    /// Volume, in 1e-8 lot units.
    pub volume: u64,
    /// Profit in account currency.
    pub profit: f64,
    /// Commission.
    pub commission: f64,
    /// Accumulated swap.
    pub swap: f64,
    /// Magic number (expert/client tag).
    pub magic: i64,
    /// Comment text.
    pub comment: String,
    /// Profit conversion rate to account currency.
    pub profit_rate: f64,
    /// Margin conversion rate to account currency.
    pub margin_rate: f64,
    /// Contract size at the time of the record.
    pub contract_size: f64,
    /// Decimal digits of the account currency.
    pub money_digits: i32,
}

impl Deal {
    /// Parse a 672-byte deal/position record.
    ///
    /// # Errors
    ///
    /// Returns an error if `bytes` is not exactly 672 bytes long.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let r = Record::new(bytes, 672)?;
        Ok(Self {
            ticket: r.u64(0),
            order: r.u64(88),
            position: r.u64(288),
            symbol: r.text(120, 64),
            kind: r.i32(184),
            entry: r.i32(188),
            time: r.i64(104),
            time_ms: r.i64(548),
            price_open: r.f64(192),
            price: r.f64(200),
            sl: r.f64(208),
            tp: r.f64(216),
            volume: r.u64(224),
            profit: r.f64(232),
            commission: r.f64(256),
            swap: r.f64(272),
            magic: r.i64(280),
            comment: r.text(296, 64),
            profit_rate: r.f64(240),
            margin_rate: r.f64(248),
            contract_size: r.f64(360),
            money_digits: r.i32(372),
        })
    }
}

/// Result of a trade request, taken from a command-55 kind-35 update.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeResult {
    /// Identifier of the request this result answers.
    pub request_id: i32,
    /// Status code; see [`Self::is_final`] and [`Self::is_success`].
    pub status: i32,
    /// Deal ticket created by the request, 0 if none.
    pub deal: u64,
    /// Order ticket created or affected by the request.
    pub ticket: u64,
    /// Volume, in 1e-8 lot units.
    pub volume: u64,
    /// Execution price.
    pub price: f64,
    /// Broker comment text.
    pub comment: String,
}

impl TradeResult {
    /// Decode every result in a kind-35 update body.
    ///
    /// # Errors
    ///
    /// Returns an error if the update is malformed or a result record is not
    /// exactly 260 bytes.
    pub fn decode_update(bytes: &[u8]) -> Result<Vec<Self>> {
        crate::trade::parse_trade_update_35(bytes)?
            .records
            .into_iter()
            .map(|update| {
                let r = Record::new(&update.result, 260)?;
                Ok(Self {
                    request_id: i32::from_le_bytes(update.request[..4].try_into().unwrap()),
                    status: r.i32(0),
                    deal: r.u64(4),
                    ticket: r.u64(12),
                    volume: r.u64(20),
                    price: r.f64(28),
                    comment: r.text(68, 64),
                })
            })
            .collect()
    }
    /// Whether the status is a final outcome (`status >= 10004`).
    pub fn is_final(&self) -> bool {
        self.status >= 10004
    }
    /// Whether the status is one of the success codes (10008 to 10010).
    pub fn is_success(&self) -> bool {
        matches!(self.status, 10008..=10010)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn execution_result_keeps_deal_and_order_identifiers_distinct() {
        let mut bytes = vec![0; 1217];
        bytes[0] = 35;
        bytes[1..5].copy_from_slice(&1i32.to_le_bytes());
        bytes[157..161].copy_from_slice(&42i32.to_le_bytes());
        bytes[957..961].copy_from_slice(&10009i32.to_le_bytes());
        bytes[961..969].copy_from_slice(&100u64.to_le_bytes());
        bytes[969..977].copy_from_slice(&200u64.to_le_bytes());
        let r = TradeResult::decode_update(&bytes).unwrap();
        assert_eq!((r[0].request_id, r[0].deal, r[0].ticket), (42, 100, 200));
        assert!(r[0].is_success());
    }
    #[test]
    fn symbol_swap_reads_mode_both_sides_and_the_triple_day() {
        let mut info = vec![0; 1952];
        info[1424..1428].copy_from_slice(&5i32.to_le_bytes());
        let mut group = vec![0; 1228];
        group[1044..1048].copy_from_slice(&1i32.to_le_bytes());
        group[1048..1056].copy_from_slice(&(-6.22f64).to_le_bytes());
        group[1056..1064].copy_from_slice(&1.75f64.to_le_bytes());
        group[1068..1072].copy_from_slice(&360i32.to_le_bytes());
        for (d, n) in [0.0f64, 1.0, 1.0, 3.0, 1.0, 1.0, 0.0].iter().enumerate() {
            group[1108 + 8 * d..1116 + 8 * d].copy_from_slice(&n.to_le_bytes());
        }
        let s = Symbol::parse(&info, &group).unwrap();
        assert_eq!(
            (s.swap_mode, s.swap_long, s.swap_short, s.swap_year_days),
            (1, -6.22, 1.75, 360)
        );
        assert_eq!(s.triple_swap_day(), Some(3), "Wednesday");
        assert_eq!(
            Symbol::parse(&info, &[0; 1228]).unwrap().triple_swap_day(),
            None
        );
    }
    #[test]
    fn filled_order_keeps_initial_volume_and_zero_remaining() {
        let mut record = [0; 636];
        record[252..260].copy_from_slice(&2_000_000u64.to_le_bytes());
        record[176..184].copy_from_slice(&1234i64.to_le_bytes());
        let order = Order::parse(&record).unwrap();
        assert_eq!(order.volume_initial, 2_000_000);
        assert_eq!(order.volume, 0);
        assert_eq!(order.time_done, 1234);
    }
}

//! Explicit initial synchronization projection. No live state or execution authority.
use crate::{
    account::AccountState,
    error::{ProtocolError, Result},
    records::{Deal, Order, Symbol},
    sync::SynchronizedState,
};
use serde::Serialize;

fn finite(values: &[f64]) -> Result<()> {
    if values.iter().any(|value| !value.is_finite()) {
        return Err(ProtocolError::new(
            "native snapshot contains a nonfinite value",
        ));
    }
    Ok(())
}
pub(crate) fn lots(units: u64) -> String {
    let whole = units / 100_000_000;
    let fractional = units % 100_000_000;
    if fractional == 0 {
        whole.to_string()
    } else {
        format!("{whole}.{:08}", fractional)
            .trim_end_matches('0')
            .to_string()
    }
}
#[derive(Serialize)]
struct AccountProjection<'a> {
    login: String,
    profile_server: &'a str,
    profile_mode: &'a str,
    read_only: bool,
    balance: f64,
    credit: f64,
    blocked: f64,
    leverage: i32,
    trade_flags: i32,
}
#[derive(Serialize)]
struct TermsProjection<'a> {
    currency: &'a str,
    currency_digits: i32,
    accounting_method: i32,
    margin_mode: i32,
}
#[derive(Serialize)]
pub(crate) struct SymbolProjection<'a> {
    id: i32,
    name: &'a str,
    digits: i32,
    point: f64,
    contract_size: f64,
    tick_size: f64,
    broker_tick_value: f64,
    profit_currency: &'a str,
    base_currency: &'a str,
    margin_currency: &'a str,
    calculation_mode: i32,
    execution_mode: i32,
    trade_mode: i32,
    filling_flags: i32,
    order_flags: i32,
    volume_min_units: String,
    volume_min_lots: String,
    volume_max_units: String,
    volume_max_lots: String,
    volume_step_units: String,
    volume_step_lots: String,
    stops_level: i32,
    freeze_level: i32,
    initial_margin: f64,
    maintenance_margin: f64,
    margin_rates: &'a [f64; 8],
    maintenance_margin_rates: &'a [f64; 8],
    expiration_flags: i32,
    margin_flags: u32,
    hedged_margin: f64,
}
pub(crate) fn symbol_projection(record: &Symbol) -> Result<SymbolProjection<'_>> {
    finite(&[
        record.point,
        record.contract_size,
        record.tick_size,
        record.tick_value,
        record.initial_margin,
        record.maintenance_margin,
        record.hedged_margin,
    ])?;
    finite(&record.margin_rates)?;
    finite(&record.maintenance_margin_rates)?;
    if !(0..=12).contains(&record.digits) {
        return Err(ProtocolError::new("invalid native snapshot symbol digits"));
    }
    Ok(SymbolProjection {
        id: record.id,
        name: &record.name,
        digits: record.digits,
        point: record.point,
        contract_size: record.contract_size,
        tick_size: record.tick_size,
        broker_tick_value: record.tick_value,
        profit_currency: &record.profit_currency,
        base_currency: &record.base_currency,
        margin_currency: &record.margin_currency,
        calculation_mode: record.calculation_mode,
        execution_mode: record.execution_mode,
        trade_mode: record.trade_mode,
        filling_flags: record.filling_flags,
        order_flags: record.order_flags,
        volume_min_units: record.volume_min.to_string(),
        volume_min_lots: lots(record.volume_min),
        volume_max_units: record.volume_max.to_string(),
        volume_max_lots: lots(record.volume_max),
        volume_step_units: record.volume_step.to_string(),
        volume_step_lots: lots(record.volume_step),
        stops_level: record.stops_level,
        freeze_level: record.freeze_level,
        initial_margin: record.initial_margin,
        maintenance_margin: record.maintenance_margin,
        margin_rates: &record.margin_rates,
        maintenance_margin_rates: &record.maintenance_margin_rates,
        expiration_flags: record.expiration_flags,
        margin_flags: record.margin_flags,
        hedged_margin: record.hedged_margin,
    })
}
#[derive(Serialize)]
pub(crate) struct OrderProjection<'a> {
    ticket: String,
    symbol: &'a str,
    kind: i32,
    state: i32,
    time: String,
    history_stamp: String,
    time_done: String,
    expiration: String,
    price: f64,
    stop_limit: f64,
    sl: f64,
    tp: f64,
    volume_units: String,
    volume_lots: String,
    volume_initial_units: String,
    volume_initial_lots: String,
    magic: String,
    comment: &'a str,
}
pub(crate) fn order_projection(record: &Order) -> Result<OrderProjection<'_>> {
    finite(&[record.price, record.stop_limit, record.sl, record.tp])?;
    Ok(OrderProjection {
        ticket: record.ticket.to_string(),
        symbol: &record.symbol,
        kind: record.kind,
        state: record.state,
        time: record.time.to_string(),
        history_stamp: record.history_stamp.to_string(),
        time_done: record.time_done.to_string(),
        expiration: record.expiration.to_string(),
        price: record.price,
        stop_limit: record.stop_limit,
        sl: record.sl,
        tp: record.tp,
        volume_units: record.volume.to_string(),
        volume_lots: lots(record.volume),
        volume_initial_units: record.volume_initial.to_string(),
        volume_initial_lots: lots(record.volume_initial),
        magic: record.magic.to_string(),
        comment: &record.comment,
    })
}
#[derive(Serialize)]
pub(crate) struct PositionProjection<'a> {
    ticket: String,
    order: String,
    position: String,
    symbol: &'a str,
    kind: i32,
    entry: i32,
    time: String,
    time_ms: String,
    price_open: f64,
    price: f64,
    sl: f64,
    tp: f64,
    volume_units: String,
    volume_lots: String,
    profit: f64,
    commission: f64,
    swap: f64,
    magic: String,
    comment: &'a str,
    profit_rate: f64,
    margin_rate: f64,
    contract_size: f64,
    money_digits: i32,
}
pub(crate) fn position_projection(record: &Deal) -> Result<PositionProjection<'_>> {
    finite(&[
        record.price_open,
        record.price,
        record.sl,
        record.tp,
        record.profit,
        record.commission,
        record.swap,
        record.profit_rate,
        record.margin_rate,
        record.contract_size,
    ])?;
    Ok(PositionProjection {
        ticket: record.ticket.to_string(),
        order: record.order.to_string(),
        position: record.position.to_string(),
        symbol: &record.symbol,
        kind: record.kind,
        entry: record.entry,
        time: record.time.to_string(),
        time_ms: record.time_ms.to_string(),
        price_open: record.price_open,
        price: record.price,
        sl: record.sl,
        tp: record.tp,
        volume_units: record.volume.to_string(),
        volume_lots: lots(record.volume),
        profit: record.profit,
        commission: record.commission,
        swap: record.swap,
        magic: record.magic.to_string(),
        comment: &record.comment,
        profit_rate: record.profit_rate,
        margin_rate: record.margin_rate,
        contract_size: record.contract_size,
        money_digits: record.money_digits,
    })
}
#[derive(Serialize)]
struct NativeReadSnapshot<'a> {
    schema_version: u8,
    source: &'static str,
    completeness: &'static str,
    live_freshness: &'static str,
    sections: &'a crate::sync::SyncSections,
    account: AccountProjection<'a>,
    terms: Option<TermsProjection<'a>>,
    server_timezone_minutes: Option<i32>,
    symbols: Vec<SymbolProjection<'a>>,
    orders: Vec<OrderProjection<'a>>,
    positions: Vec<PositionProjection<'a>>,
}
pub(crate) fn initial_snapshot_json(
    state: &SynchronizedState,
    account: AccountState,
    server: &str,
    mode: &str,
    read_only: bool,
) -> Result<String> {
    finite(&[account.balance, account.credit, account.blocked])?;
    if state
        .server_timezone_minutes
        .is_some_and(|value| !(-840..=840).contains(&value))
    {
        return Err(ProtocolError::new(
            "invalid native snapshot timezone minutes",
        ));
    }
    let projection = NativeReadSnapshot {
        schema_version: 1,
        source: "native_sync_baseline",
        completeness: "unknown",
        live_freshness: "not_established",
        sections: &state.sections,
        account: AccountProjection {
            login: account.login.to_string(),
            profile_server: server,
            profile_mode: mode,
            read_only,
            balance: account.balance,
            credit: account.credit,
            blocked: account.blocked,
            leverage: account.leverage,
            trade_flags: account.trade_flags,
        },
        terms: state.terms.as_ref().map(|terms| TermsProjection {
            currency: &terms.currency,
            currency_digits: terms.currency_digits,
            accounting_method: terms.accounting_method,
            margin_mode: terms.margin_mode,
        }),
        server_timezone_minutes: state.server_timezone_minutes,
        symbols: state
            .symbols
            .iter()
            .map(symbol_projection)
            .collect::<Result<_>>()?,
        orders: state
            .orders
            .iter()
            .map(order_projection)
            .collect::<Result<_>>()?,
        positions: state
            .positions
            .iter()
            .map(position_projection)
            .collect::<Result<_>>()?,
    };
    let json = serde_json::to_string(&projection)
        .map_err(|_| ProtocolError::new("native snapshot could not serialize"))?;
    if json.len() > 64 * 1024 * 1024 {
        return Err(ProtocolError::new(
            "native snapshot exceeds 64 MiB JSON limit",
        ));
    }
    Ok(json)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> SynchronizedState {
        SynchronizedState {
            sections: crate::sync::SyncSections {
                account: crate::sync::SyncSectionPresence::Provided,
                symbols: crate::sync::SyncSectionPresence::Provided,
                orders: crate::sync::SyncSectionPresence::Provided,
                positions: crate::sync::SyncSectionPresence::Provided,
                ..Default::default()
            },
            account: AccountState {
                login: u64::MAX,
                balance: 123.5,
                credit: 0.0,
                blocked: -4.0,
                leverage: 100,
                trade_flags: 0,
            },
            terms: None,
            symbols: vec![Symbol::parse(&[0; 1952], &[0; 1228]).unwrap()],
            orders: vec![Order::parse(&[0; 636]).unwrap()],
            positions: vec![Deal::parse(&[0; 672]).unwrap()],
            server_timezone_minutes: None,
            access_points: vec![],
        }
    }
    fn project(state: &SynchronizedState) -> Result<String> {
        initial_snapshot_json(state, state.account, "Configured", "demo", false)
    }
    #[test]
    fn identifiers_and_volume_remain_exact_and_availability_is_explicit() {
        let mut state = fixture();
        state.orders[0].ticket = u64::MAX;
        state.orders[0].volume = u64::MAX;
        state.orders[0].magic = i64::MIN;
        state.positions[0].position = u64::MAX;
        let value: serde_json::Value = serde_json::from_str(&project(&state).unwrap()).unwrap();
        assert_eq!(value["account"]["login"], u64::MAX.to_string());
        assert_eq!(value["account"]["profile_server"], "Configured");
        assert!(value["account"].get("mode").is_none());
        assert_eq!(value["orders"][0]["ticket"], u64::MAX.to_string());
        assert_eq!(value["orders"][0]["volume_lots"], "184467440737.09551615");
        assert_eq!(value["orders"][0]["magic"], i64::MIN.to_string());
        assert_eq!(value["positions"][0]["position"], u64::MAX.to_string());
        assert!(value["terms"].is_null());
        assert!(value["server_timezone_minutes"].is_null());
        assert_eq!(value["sections"]["account"], "provided");
        assert_eq!(value["sections"]["orders"], "provided");
        assert_eq!(value["sections"]["terms"], "absent");
        assert_eq!(value["live_freshness"], "not_established");
        assert_eq!(value["completeness"], "unknown");
        assert!(value.get("equity").is_none());
        assert!(value.get("engine").is_none());
        assert_eq!(lots(1), "0.00000001");
        assert_eq!(lots(100_000_000), "1");
        assert_eq!(lots(110_000_000), "1.1");
    }
    #[test]
    fn malformed_floats_and_timezone_are_refused() {
        let mut state = fixture();
        state.symbols[0].margin_rates[7] = f64::NAN;
        assert!(project(&state).is_err());
        let mut state = fixture();
        state.orders[0].stop_limit = f64::INFINITY;
        assert!(project(&state).is_err());
        let mut state = fixture();
        state.positions[0].profit_rate = f64::NEG_INFINITY;
        assert!(project(&state).is_err());
        let mut state = fixture();
        state.account.balance = f64::NAN;
        assert!(project(&state).is_err());
        let mut state = fixture();
        state.server_timezone_minutes = Some(841);
        assert!(project(&state).is_err());
        state.server_timezone_minutes = Some(-840);
        assert!(project(&state).is_ok());
    }
}

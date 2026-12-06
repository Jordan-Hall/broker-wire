use super::*;
use crate::{State, connection::Connection};
use broker_wire_codec::{
    account::AccountState,
    cipher::SessionCipher,
    frame::{FINAL, Frame},
    reassembly::Reassembler,
};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
};

/// Ready synthetic session over loopback. No authentication service or broker.
fn fixture() -> (Client, TcpStream, SessionCipher) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let connection = Connection::connect(listener.local_addr().unwrap()).unwrap();
    let (peer, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let account = AccountState {
        login: 12345,
        balance: 100.0,
        credit: 0.0,
        blocked: 0.0,
        leverage: 100,
        trade_flags: 0,
    };
    let session = Session {
        connection,
        summary: None,
        state: State::Ready {
            rx: SessionCipher::new(&[3; 32]).unwrap(),
            tx: SessionCipher::new(&[3; 32]).unwrap(),
            trade_key: Some(zeroize::Zeroizing::new([4; 32])),
            account,
            read_only: false,
            messages: Reassembler::default(),
        },
    };
    let mut info = [0; 1952];
    info[8..20].copy_from_slice(
        &"XAUUSD"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    info[1424..1428].copy_from_slice(&2i32.to_le_bytes());
    info[1444..1448].copy_from_slice(&1i32.to_le_bytes());
    let symbol = Symbol::parse(&info, &[0; 1228]).unwrap();
    let state = SynchronizedState {
        sections: broker_wire_codec::sync::SyncSections {
            account: broker_wire_codec::sync::SyncSectionPresence::Provided,
            symbols: broker_wire_codec::sync::SyncSectionPresence::Provided,
            routing: broker_wire_codec::sync::SyncSectionPresence::Provided,
            ..Default::default()
        },
        account,
        terms: None,
        symbols: vec![symbol],
        orders: Vec::new(),
        positions: Vec::new(),
        server_timezone_minutes: Some(0),
        access_points: Vec::new(),
    };
    let symbol_names: HashMap<String, usize> = state
        .symbols
        .iter()
        .enumerate()
        .map(|(index, s)| (s.name.clone(), index))
        .collect();
    let client = Client {
        session,
        state,
        quotes: BTreeMap::new(),
        quote_observations: BTreeMap::new(),
        account_mode: Some("demo".into()),
        subscriptions: BTreeSet::new(),
        symbol_ids: [(1, 0)].into(),
        symbol_names,
        changed_quotes: Vec::new(),
        depth_subscriptions: BTreeSet::new(),
        changed_depth: Vec::new(),
        last_ping: Instant::now(),
        last_receive: Instant::now(),
        receive_deadline: RECEIVE_DEADLINE,
        healthy: true,
        account_server: "Synthetic-Demo".into(),
        requests: Default::default(),
        trade_pending: BTreeMap::new(),
        used_trade_ids: BTreeSet::new(),
        trade_results: BTreeMap::new(),
        changed_trade_results: Vec::new(),
        deal_cache: history::DealCache::new(Some(100)),
    };
    (client, peer, SessionCipher::new(&[3; 32]).unwrap())
}

fn read_frame(peer: &mut TcpStream) -> Frame {
    let mut header = [0; 9];
    peer.read_exact(&mut header).unwrap();
    let mut body = vec![0; i32::from_le_bytes(header[1..5].try_into().unwrap()) as usize];
    peer.read_exact(&mut body).unwrap();
    Frame::new(
        header[0],
        u16::from_le_bytes(header[5..7].try_into().unwrap()),
        u16::from_le_bytes(header[7..9].try_into().unwrap()),
        body,
    )
}

fn push(
    client: &mut Client,
    peer: &mut TcpStream,
    tx: &mut SessionCipher,
    command: u8,
    sequence: u16,
    body: &[u8],
) {
    peer.write_all(&Frame::new(command, sequence, FINAL, tx.encrypt(body)).pack())
        .unwrap();
    assert!(client.poll(Duration::from_secs(1)).unwrap().is_some());
}

fn result(request: i32, status: i32, ticket: u64) -> Vec<u8> {
    let mut body = vec![0; 1217];
    body[0] = 35;
    body[1..5].copy_from_slice(&1i32.to_le_bytes());
    body[157..161].copy_from_slice(&request.to_le_bytes());
    body[957..961].copy_from_slice(&status.to_le_bytes());
    body[969..977].copy_from_slice(&ticket.to_le_bytes());
    body
}

#[test]
fn slow_history_shares_socket_with_live_quotes_balance_and_final_trade_receipts() {
    let (mut client, mut peer, mut tx) = fixture();
    let mut history = DealRequest::new(0, 200);
    assert!(history.advance(&mut client).unwrap().is_none());
    let history_frame = read_frame(&mut peer);
    assert_eq!(history_frame.command, 101);
    let record = broker_wire_codec::trade::build_trade_record(
        &broker_wire_codec::trade::MarketTradeFields {
            request_id: 42,
            login: 12345,
            symbol: "XAUUSD".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(client.begin_trade(&record).unwrap(), 42);
    read_frame(&mut peer);
    let quote = broker_wire_codec::quotes::encode_quote(
        &broker_wire_codec::quotes::QuoteInput {
            symbol_id: 1,
            seconds: 150,
            mask: 3,
            values: [(0, 210_100), (1, 210_200)].into(),
            ..Default::default()
        },
        50,
    )
    .unwrap();
    push(&mut client, &mut peer, &mut tx, 50, 50, &quote);
    assert_eq!(client.take_quotes()[0].bid, 2101.0);
    assert!(history.advance(&mut client).unwrap().is_none());
    let mut account = vec![19];
    account.extend(1i32.to_le_bytes());
    account.extend([0; 216]);
    let mut record = vec![0; broker_wire_codec::account::ACCOUNT_REC_SIZE];
    record[..8].copy_from_slice(&12345u64.to_le_bytes());
    record[1836..1844].copy_from_slice(&312.5f64.to_le_bytes());
    account.extend(record);
    push(&mut client, &mut peer, &mut tx, 55, 51, &account);
    assert_eq!(client.state.account.balance, 312.5);
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        52,
        &result(42, 10002, 900),
    );
    assert!(
        client.finish_trade(42).is_none(),
        "a provisional ticket is not a final result"
    );
    client.trade_pending.get_mut(&42).unwrap().deadline =
        Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    assert!(matches!(
        client.finish_trade(42),
        Some(TradeOutcome::Uncertain(_))
    ));
    let another = broker_wire_codec::trade::build_trade_record(
        &broker_wire_codec::trade::MarketTradeFields {
            request_id: 43,
            login: 12345,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        client.begin_trade(&another).unwrap(),
        43,
        "an overdue trade no longer holds back every other trade"
    );
    read_frame(&mut peer);
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        53,
        &result(0, 10009, 900),
    );
    let Some(TradeOutcome::Confirmed(done)) = client.finish_trade(42) else {
        panic!("missing final result")
    };
    assert_eq!((done.request_id, done.ticket), (42, 900));
    assert!(!client.trade_pending.contains_key(&42));
    assert!(
        client.finish_trade(43).is_none(),
        "43 still awaits its own result"
    );
    assert_eq!(client.take_trade_receipts().len(), 1);
    let mut body = vec![33];
    body.extend(0i32.to_le_bytes());
    body.extend(0i32.to_le_bytes());
    push(
        &mut client,
        &mut peer,
        &mut tx,
        101,
        history_frame.sequence,
        &body,
    );
    assert!(history.advance(&mut client).unwrap().unwrap().is_empty());
    assert!(
        client.deals(0, 200).unwrap().is_empty(),
        "seeded history is served without another socket request"
    );
}

#[test]
fn out_of_order_history_responses_match_both_command_and_sequence() {
    let (mut client, mut peer, mut tx) = fixture();
    let first = client.begin_request(101, &[33]).unwrap();
    let a = read_frame(&mut peer);
    let second = client.begin_request(101, &[32]).unwrap();
    let b = read_frame(&mut peer);
    push(
        &mut client,
        &mut peer,
        &mut tx,
        102,
        a.sequence,
        b"wrong command",
    );
    push(&mut client, &mut peer, &mut tx, 101, b.sequence, b"second");
    assert!(client.finish_request(first).unwrap().is_none());
    assert_eq!(
        client.finish_request(second).unwrap().unwrap().payload,
        b"second"
    );
    push(&mut client, &mut peer, &mut tx, 101, a.sequence, b"first");
    assert_eq!(
        client.finish_request(first).unwrap().unwrap().payload,
        b"first"
    );
}

#[test]
fn final_rejection_without_ticket_keeps_early_ticket_and_releases_admission() {
    let (mut client, mut peer, mut tx) = fixture();
    let record = broker_wire_codec::trade::build_trade_record(
        &broker_wire_codec::trade::MarketTradeFields {
            request_id: 42,
            login: 12345,
            ..Default::default()
        },
    )
    .unwrap();
    client.begin_trade(&record).unwrap();
    read_frame(&mut peer);
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        1,
        &result(42, 10002, 123),
    );
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        2,
        &result(42, 10016, 0),
    );
    let Some(TradeOutcome::Confirmed(done)) = client.finish_trade(42) else {
        panic!()
    };
    assert_eq!((done.ticket, done.status), (123, 10016));
    assert!(client.trade_pending.is_empty());
}

#[test]
fn settlement_only_releases_the_request_the_engine_proved() {
    let (mut client, mut peer, _) = fixture();
    let record = broker_wire_codec::trade::build_trade_record(
        &broker_wire_codec::trade::MarketTradeFields {
            request_id: 42,
            login: 12345,
            ..Default::default()
        },
    )
    .unwrap();
    client.begin_trade(&record).unwrap();
    read_frame(&mut peer);
    client.settle_trade(41);
    assert!(client.trade_pending.contains_key(&42));
    client.settle_trade(42);
    assert!(client.trade_pending.is_empty());
    assert!(
        client
            .begin_trade(&record)
            .unwrap_err()
            .to_string()
            .contains("already used"),
        "a settled request ID is never sent again on this session"
    );
}

#[test]
fn receipt_tracker_cannot_move_to_another_login_or_server() {
    let (mut original, mut peer, _) = fixture();
    let record = broker_wire_codec::trade::build_trade_record(
        &broker_wire_codec::trade::MarketTradeFields {
            request_id: 42,
            login: 12345,
            ..Default::default()
        },
    )
    .unwrap();
    original.begin_trade(&record).unwrap();
    read_frame(&mut peer);
    let tracker = original.unresolved_trades().pop().unwrap();
    let (mut other, _, _) = fixture();
    other.state.account.login = 54321;
    assert!(
        other
            .resume_trade_receipts(tracker.clone())
            .unwrap_err()
            .to_string()
            .contains("different account")
    );
    other.state.account.login = 12345;
    other.account_server = "Other-Demo".into();
    assert!(
        other
            .resume_trade_receipts(tracker.clone())
            .unwrap_err()
            .to_string()
            .contains("different account")
    );
    other.account_server = "Synthetic-Demo".into();
    other.resume_trade_receipts(tracker.clone()).unwrap();
    assert!(
        other.resume_trade_receipts(tracker).is_err(),
        "one request is tracked once"
    );
}

#[test]
fn trade_for_another_login_is_rejected_before_writing() {
    let (mut client, mut peer, _) = fixture();
    let record = broker_wire_codec::trade::build_trade_record(
        &broker_wire_codec::trade::MarketTradeFields {
            request_id: 42,
            login: 54321,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        client
            .begin_trade(&record)
            .unwrap_err()
            .to_string()
            .contains("different account")
    );
    peer.set_nonblocking(true).unwrap();
    assert_eq!(
        peer.read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn trade(request_id: i32) -> Vec<u8> {
    broker_wire_codec::trade::build_trade_record(&broker_wire_codec::trade::MarketTradeFields {
        request_id,
        login: 12345,
        symbol: "XAUUSD".into(),
        ..Default::default()
    })
    .unwrap()
}

fn confirmed(client: &Client, request: i32) -> TradeResult {
    match client.finish_trade(request) {
        Some(TradeOutcome::Confirmed(done)) => done,
        other => panic!("request {request}: expected a final result, got {other:?}"),
    }
}

#[test]
fn several_trades_in_flight_each_take_their_own_result_in_any_order() {
    let (mut client, mut peer, mut tx) = fixture();
    for id in [42, 43, 44] {
        assert_eq!(client.begin_trade(&trade(id)).unwrap(), id);
        read_frame(&mut peer);
    }
    assert_eq!(client.trades_in_flight(), 3);
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        1,
        &result(44, 10009, 944),
    );
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        2,
        &result(42, 10002, 942),
    );
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        3,
        &result(43, 10002, 943),
    );
    assert_eq!(confirmed(&client, 44).ticket, 944);
    assert!(
        client.finish_trade(42).is_none(),
        "provisional is not final"
    );
    assert!(
        client.finish_trade(43).is_none(),
        "provisional is not final"
    );
    // The final for 43 names only its ticket; the final for 42 only its request.
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        4,
        &result(0, 10009, 943),
    );
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        5,
        &result(42, 10016, 0),
    );
    let done = confirmed(&client, 43);
    assert_eq!(
        (done.request_id, done.ticket, done.status),
        (43, 943, 10009)
    );
    let done = confirmed(&client, 42);
    assert_eq!(
        (done.request_id, done.ticket, done.status),
        (42, 942, 10016)
    );
    assert_eq!(client.trades_in_flight(), 0);
    let mut receipts: Vec<_> = client
        .take_trade_receipts()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    receipts.sort_unstable();
    assert_eq!(receipts, vec![42, 43, 44]);
}

#[test]
fn a_result_without_request_id_is_matched_only_by_a_single_learned_ticket() {
    let (mut client, mut peer, mut tx) = fixture();
    for id in [42, 43] {
        client.begin_trade(&trade(id)).unwrap();
        read_frame(&mut peer);
    }
    // No request has learned ticket 777: the result belongs to nobody here.
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        1,
        &result(0, 10009, 777),
    );
    // A result naming a request this session never sent is ignored too.
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        2,
        &result(99, 10009, 42),
    );
    assert!(client.finish_trade(42).is_none() && client.finish_trade(43).is_none());
    assert!(client.trade_receipt(99).is_none());
    // Two requests claiming one ticket: a bare-ticket result is not guessed.
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        3,
        &result(42, 10002, 500),
    );
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        4,
        &result(43, 10002, 500),
    );
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        5,
        &result(0, 10009, 500),
    );
    assert!(client.finish_trade(42).is_none() && client.finish_trade(43).is_none());
    assert!(client.take_trade_receipts().is_empty());
}

#[test]
fn a_final_result_after_the_deadline_is_still_recorded_and_delivered() {
    let (mut client, mut peer, mut tx) = fixture();
    assert_eq!(TRADE_RESULT_DEADLINE, Duration::from_secs(90));
    client.begin_trade(&trade(42)).unwrap();
    read_frame(&mut peer);
    assert!(client.finish_trade(42).is_none(), "well inside 90 s");
    client.trade_pending.get_mut(&42).unwrap().deadline =
        Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    assert!(matches!(
        client.finish_trade(42),
        Some(TradeOutcome::Uncertain(_))
    ));
    assert_eq!(
        client.trades_in_flight(),
        1,
        "an overdue trade stays tracked"
    );
    push(
        &mut client,
        &mut peer,
        &mut tx,
        55,
        1,
        &result(42, 10009, 900),
    );
    assert_eq!(confirmed(&client, 42).ticket, 900);
    assert_eq!(client.take_trade_receipts().len(), 1);
}

#[test]
fn trades_in_flight_are_bounded_and_the_refused_one_is_never_written() {
    let (mut client, mut peer, _) = fixture();
    for id in 1..=MAX_TRADES_IN_FLIGHT as i32 {
        client.begin_trade(&trade(id)).unwrap();
        read_frame(&mut peer);
    }
    assert!(
        client
            .begin_trade(&trade(100))
            .unwrap_err()
            .to_string()
            .contains("too many")
    );
    peer.set_nonblocking(true).unwrap();
    assert_eq!(
        peer.read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    peer.set_nonblocking(false).unwrap();
    client.settle_trade(1);
    client.begin_trade(&trade(100)).unwrap();
}

#[test]
fn every_unresolved_trade_follows_a_redial_and_gets_its_late_result() {
    let (mut original, mut peer, _) = fixture();
    for id in [42, 43] {
        original.begin_trade(&trade(id)).unwrap();
        read_frame(&mut peer);
    }
    let (mut redialed, mut peer, mut tx) = fixture();
    for tracker in original.unresolved_trades() {
        redialed.resume_trade_receipts(tracker).unwrap();
    }
    assert_eq!(redialed.trades_in_flight(), 2);
    assert!(
        redialed
            .begin_trade(&trade(43))
            .unwrap_err()
            .to_string()
            .contains("already used"),
        "a resumed request ID is not reused on the new session"
    );
    push(
        &mut redialed,
        &mut peer,
        &mut tx,
        55,
        1,
        &result(43, 10009, 943),
    );
    assert_eq!(confirmed(&redialed, 43).ticket, 943);
    assert!(redialed.finish_trade(42).is_none());
}

#[test]
fn a_subscription_does_not_hold_back_the_keepalive() {
    let (mut client, mut peer, _) = fixture();
    client.last_ping = Instant::now().checked_sub(Duration::from_secs(11)).unwrap();
    client.subscribe(&["XAUUSD".to_string()]).unwrap();
    assert_ne!(
        read_frame(&mut peer).command,
        10,
        "the subscription itself is not the keepalive"
    );
    let _ = client.poll(Duration::from_millis(20));
    assert_eq!(
        read_frame(&mut peer).command,
        10,
        "a keepalive is due whatever else was sent"
    );
}

fn price_packet(seconds: i128, values: &[(u32, i128)]) -> Vec<u8> {
    broker_wire_codec::quotes::encode_quote(
        &broker_wire_codec::quotes::QuoteInput {
            symbol_id: 1,
            seconds,
            mask: values.iter().fold(0, |mask, (bit, _)| mask | (1u64 << bit)),
            values: values.iter().copied().collect(),
            ..Default::default()
        },
        50,
    )
    .unwrap()
}

#[test]
fn invalid_prices_discard_cached_and_queued_quotes_and_require_resynchronization() {
    for bad_bid in [0, -1, 9_007_199_254_740_992, 210_300] {
        let (mut client, mut peer, mut tx) = fixture();
        push(
            &mut client,
            &mut peer,
            &mut tx,
            50,
            1,
            &price_packet(150, &[(0, 210_100), (1, 210_200)]),
        );
        assert_eq!(client.quotes["XAUUSD"].bid, 2101.0);
        let bad = price_packet(151, &[(0, bad_bid)]);
        peer.write_all(&Frame::new(50, 2, FINAL, tx.encrypt(&bad)).pack())
            .unwrap();
        assert!(client.poll(Duration::from_secs(1)).is_err());
        assert!(!client.healthy);
        assert!(client.quotes.is_empty());
        assert!(client.take_quotes().is_empty());
        assert!(
            client
                .poll(Duration::from_secs(1))
                .unwrap_err()
                .to_string()
                .contains("fresh synchronization")
        );
    }
}

#[test]
fn a_one_side_update_preserves_the_older_opposite_side_clock() {
    let (mut client, mut peer, mut tx) = fixture();
    push(
        &mut client,
        &mut peer,
        &mut tx,
        50,
        1,
        &price_packet(150, &[(0, 210_100), (1, 210_200)]),
    );
    client.take_quotes();
    push(
        &mut client,
        &mut peer,
        &mut tx,
        50,
        2,
        &price_packet(180, &[(0, 210_150)]),
    );
    let quote = client.take_quotes().pop().unwrap();
    assert_eq!((quote.bid, quote.ask), (2101.5, 2102.0));
    assert_eq!(
        (quote.bid_time_ms, quote.ask_time_ms, quote.time_ms),
        (180_000, 150_000, 150_000)
    );
    push(
        &mut client,
        &mut peer,
        &mut tx,
        50,
        3,
        &price_packet(181, &[(1, 210_250)]),
    );
    assert_eq!(client.take_quotes()[0].time_ms, 180_000);
}

#[test]
fn a_partial_observation_cannot_publish_an_invented_opposite_price() {
    let (mut client, mut peer, mut tx) = fixture();
    push(
        &mut client,
        &mut peer,
        &mut tx,
        50,
        1,
        &price_packet(150, &[(0, 210_100)]),
    );
    assert!(client.quotes.is_empty());
    assert!(client.take_quotes().is_empty());
    push(
        &mut client,
        &mut peer,
        &mut tx,
        50,
        2,
        &price_packet(180, &[(1, 210_200)]),
    );
    let quote = client.take_quotes().pop().unwrap();
    assert_eq!(
        (quote.bid, quote.ask, quote.time_ms),
        (2101.0, 2102.0, 150_000)
    );
    assert_eq!((quote.bid_time_ms, quote.ask_time_ms), (150_000, 180_000));
    assert_eq!(client.quotes["XAUUSD"], quote);
}

#[test]
fn a_catalog_precision_change_discards_old_prices_and_pending_ticks() {
    let (mut client, mut peer, mut tx) = fixture();
    push(
        &mut client,
        &mut peer,
        &mut tx,
        50,
        1,
        &price_packet(150, &[(0, 210_100), (1, 210_200)]),
    );
    let mut catalog = vec![0; 3353];
    catalog[0] = 7;
    catalog[1..5].copy_from_slice(&1i32.to_le_bytes());
    for (index, unit) in "XAUUSD".encode_utf16().enumerate() {
        catalog[45 + index * 2..47 + index * 2].copy_from_slice(&unit.to_le_bytes());
    }
    catalog[1461..1465].copy_from_slice(&3i32.to_le_bytes());
    catalog[1481..1485].copy_from_slice(&1i32.to_le_bytes());
    push(&mut client, &mut peer, &mut tx, 55, 2, &catalog);
    assert!(client.quotes.is_empty());
    assert!(client.take_quotes().is_empty());
    push(
        &mut client,
        &mut peer,
        &mut tx,
        50,
        3,
        &price_packet(151, &[(0, 210_100), (1, 210_200)]),
    );
    assert_eq!(client.take_quotes()[0].bid, 210.1);
}

#[test]
fn excessive_quote_records_discard_all_prices_and_require_resynchronization() {
    let (mut client, mut peer, mut tx) = fixture();
    push(
        &mut client,
        &mut peer,
        &mut tx,
        50,
        1,
        &price_packet(150, &[(0, 210_100), (1, 210_200)]),
    );
    assert!(!client.quotes.is_empty());
    let record = broker_wire_codec::quotes::encode_quote(
        &broker_wire_codec::quotes::QuoteInput {
            symbol_id: 1,
            seconds: 151,
            mask: 0,
            ..Default::default()
        },
        50,
    )
    .unwrap();
    let body = record.repeat(5_001);
    assert!(body.len() <= 65_536);
    peer.write_all(&Frame::new(50, 2, FINAL, tx.encrypt(&body)).pack())
        .unwrap();
    assert!(
        client
            .poll(Duration::from_secs(1))
            .unwrap_err()
            .to_string()
            .contains("record count")
    );
    assert!(!client.healthy);
    assert!(client.quotes.is_empty());
    assert!(client.quote_observations.is_empty());
    assert!(client.take_quotes().is_empty());
    assert!(
        client
            .poll(Duration::from_secs(1))
            .unwrap_err()
            .to_string()
            .contains("fresh synchronization")
    );
}

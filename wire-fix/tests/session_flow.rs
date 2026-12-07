//! End-to-end FIX flow simulation (no socket): client logon -> server ack ->
//! client NewOrderSingle(buy limit) -> server ExecutionReport(filled), verified
//! through the real Session/FixFramer/order code paths.
use broker_wire_fix::order::ExecReport;
use broker_wire_fix::{FixFramer, FixVersion, Message, NewOrder, OrdType, Session, Side, Tif};

#[test]
fn full_client_flow() {
    let mut client = Session::new(FixVersion::Fix50Sp2, "CLIENT", "BROKER", 30);

    // 1) client logon
    let logon = client.logon(Some("26023760"), Some("secret"));
    let mut fr = FixFramer::new();
    fr.push(&logon);
    let lm = fr.next_message().unwrap();
    assert_eq!(lm.msg_type(), Some("A"));
    assert_eq!(lm.get(1137), Some("9")); // FIX50SP2

    // 2) client sends a BUY LIMIT NewOrderSingle
    let order = NewOrder {
        cl_ord_id: "CL-1".into(),
        symbol: "BTCUSD".into(),
        side: Side::Buy,
        qty: 0.01,
        ord_type: OrdType::Limit,
        price: Some(75000.0),
        stop_px: None,
        tif: Tif::Gtc,
    };
    let mut om = order.to_message("20260913-00:00:00");
    let raw = client.encode(&mut om);
    assert!(Message::verify_checksum(&raw));
    let parsed = Message::decode(&raw).unwrap();
    assert_eq!(parsed.msg_type(), Some("D"));
    assert_eq!(parsed.get(44), Some("75000"));
    assert_eq!(parsed.get(34), Some("2")); // seq after logon

    // 3) broker replies with an ExecutionReport (filled) — parse it
    let mut er = Message::new();
    er.set(35, "8")
        .set(49, "BROKER")
        .set(56, "CLIENT")
        .set(34, "2")
        .set(37, "BRK-99")
        .set(11, "CL-1")
        .set(150, "F")
        .set(39, "2")
        .set(55, "BTCUSD")
        .set(32, "0.01")
        .set(31, "75000")
        .set(151, "0")
        .set(14, "0.01")
        .set(6, "75000");
    let erraw = er.encode("FIXT.1.1");
    let mut fr2 = FixFramer::new();
    fr2.push(&erraw);
    let em = fr2.next_message().unwrap();
    let report = ExecReport::parse(&em).unwrap();
    assert!(report.is_filled());
    assert_eq!(report.cl_ord_id, "CL-1");
    assert_eq!(report.order_id, "BRK-99");
    assert_eq!(report.last_px, 75000.0);
}

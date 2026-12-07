//! Real-socket FIX round-trip on localhost: a minimal FIX acceptor (simulator)
//! and the client connect over 127.0.0.1 TCP. Proves the TCP framer + session +
//! order layers work over a real stream. NOT a broker; NO real trades.
use broker_wire_fix::order::ExecReport;
use broker_wire_fix::{FixVersion, Message, NewOrder, OrdType, Session, Side, TcpFixConn, Tif};
use std::net::TcpListener;
use std::thread;

fn acceptor(listener: TcpListener) {
    // one client
    let (stream, _) = listener.accept().unwrap();
    let mut conn = TcpFixConn::from_stream(stream);
    let mut srv = Session::new(FixVersion::Fix50Sp2, "BROKER", "CLIENT", 30);
    while let Ok(Some(m)) = conn.recv() {
        match m.msg_type() {
            Some("A") => {
                let r = srv.logon(None, None);
                conn.send(&r).unwrap();
            }
            Some("D") => {
                // reply with ExecutionReport filled at the limit price
                let cl = m.get(11).unwrap_or("").to_string();
                let sym = m.get(55).unwrap_or("").to_string();
                let px = m.get(44).or(m.get(99)).unwrap_or("0").to_string();
                let qty = m.get(38).unwrap_or("0").to_string();
                let mut er = Message::new();
                er.set(35, "8")
                    .set(37, "BRK-1")
                    .set(11, cl)
                    .set(150, "F")
                    .set(39, "2")
                    .set(55, sym)
                    .set(32, qty.clone())
                    .set(31, px.clone())
                    .set(151, "0")
                    .set(14, qty)
                    .set(6, px);
                let raw = srv.encode(&mut er);
                conn.send(&raw).unwrap();
            }
            Some("5") => break, // logout
            _ => {}
        }
    }
}

#[test]
fn fix_round_trip_over_tcp() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let h = thread::spawn(move || acceptor(listener));

    let mut client = Session::new(FixVersion::Fix50Sp2, "CLIENT", "BROKER", 30);
    let mut conn = TcpFixConn::connect(&addr).unwrap();

    // logon
    let logon = client.logon(Some("26023760"), Some("x"));
    conn.send(&logon).unwrap();
    let ack = conn.recv().unwrap().unwrap();
    assert_eq!(ack.msg_type(), Some("A"));

    // send a SELL STOP pending order
    let order = NewOrder {
        cl_ord_id: "CL-1".into(),
        symbol: "BTCUSD".into(),
        side: Side::Sell,
        qty: 0.01,
        ord_type: OrdType::Stop,
        price: None,
        stop_px: Some(70000.0),
        tif: Tif::Gtc,
    };
    let mut om = order.to_message("20260913-00:00:00");
    let raw = client.encode(&mut om);
    conn.send(&raw).unwrap();

    // receive the execution report
    let er = conn.recv().unwrap().unwrap();
    let report = ExecReport::parse(&er).unwrap();
    assert!(report.is_filled());
    assert_eq!(report.cl_ord_id, "CL-1");
    assert_eq!(report.last_px, 70000.0);

    let _ = conn.send(&client.logout(None));
    h.join().unwrap();
}

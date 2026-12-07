//! FixClient over a localhost acceptor: logon, server TestRequest auto-answered
//! with a Heartbeat, then an order whose ExecutionReport is surfaced by pump().
use broker_wire_fix::connector::FixConn;
use broker_wire_fix::order::ExecReport;
use broker_wire_fix::{FixClient, FixVersion, Message, NewOrder, OrdType, Session, Side, Tif};
use std::net::{TcpListener, TcpStream};
use std::thread;

fn acceptor(listener: TcpListener) {
    let (stream, _) = listener.accept().unwrap();
    let mut conn: FixConn<TcpStream> = FixConn::from_stream(stream);
    let mut srv = Session::new(FixVersion::Fix44, "BROKER", "CLIENT", 30);
    // wait for logon
    let m = conn.recv().unwrap().unwrap();
    assert_eq!(m.msg_type(), Some("A"));
    conn.send(&srv.logon(None, None)).unwrap();
    // send a TestRequest; client must auto-reply with a Heartbeat
    conn.send(&srv.test_request("PING-1")).unwrap();
    let hb = conn.recv().unwrap().unwrap();
    assert_eq!(hb.msg_type(), Some("0"));
    assert_eq!(hb.get(112), Some("PING-1"));
    // next client message is the order -> reply with a filled ExecutionReport
    let ord = conn.recv().unwrap().unwrap();
    assert_eq!(ord.msg_type(), Some("D"));
    let cl = ord.get(11).unwrap_or("").to_string();
    let px = ord.get(44).or(ord.get(99)).unwrap_or("0").to_string();
    let qty = ord.get(38).unwrap_or("0").to_string();
    let mut er = Message::new();
    er.set(35, "8")
        .set(37, "B-1")
        .set(11, cl)
        .set(150, "F")
        .set(39, "2")
        .set(55, "BTCUSD")
        .set(32, qty.clone())
        .set(31, px.clone())
        .set(151, "0")
        .set(14, qty)
        .set(6, px);
    conn.send(&srv.encode(&mut er)).unwrap();
}

#[test]
fn client_pump_handles_admin_and_surfaces_exec_report() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let h = thread::spawn(move || acceptor(listener));

    let session = Session::new(FixVersion::Fix44, "CLIENT", "BROKER", 30);
    let conn = FixConn::connect(&addr).unwrap();
    let mut client = FixClient::new(session, conn);

    client.logon(None, None).unwrap();
    // consume logon ack
    assert!(client.pump().unwrap().is_none());
    // consume TestRequest (auto-replies heartbeat) -> None
    assert!(client.pump().unwrap().is_none());

    // send a BUY LIMIT order
    let order = NewOrder {
        cl_ord_id: "CL-7".into(),
        symbol: "BTCUSD".into(),
        side: Side::Buy,
        qty: 0.01,
        ord_type: OrdType::Limit,
        price: Some(74000.0),
        stop_px: None,
        tif: Tif::Gtc,
    };
    client.send_order(&order, "20260913-00:00:00").unwrap();

    // pump until the execution report surfaces
    let mut got = None;
    for _ in 0..5 {
        if let Some(m) = client.pump().unwrap() {
            got = Some(m);
            break;
        }
    }
    let er = ExecReport::parse(&got.expect("exec report")).unwrap();
    assert!(er.is_filled());
    assert_eq!(er.cl_ord_id, "CL-7");
    assert_eq!(er.last_px, 74000.0);
    h.join().unwrap();
}

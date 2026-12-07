//! Open API client over a localhost acceptor: application auth -> account auth ->
//! subscribe spots -> new order, with the acceptor replying auth-res, spot-event,
//! and an execution event that pump() surfaces. Plaintext TCP; TLS-swappable.
use broker_wire_openapi::marketdata::{SPOT_EVENT, SUBSCRIBE_SPOTS_REQ, SpotEvent};
use broker_wire_openapi::message::{
    ACCOUNT_AUTH_REQ, ACCOUNT_AUTH_RES, APPLICATION_AUTH_REQ, APPLICATION_AUTH_RES,
    EXECUTION_EVENT, NEW_ORDER_REQ, ProtoMessage,
};
use broker_wire_openapi::order::{NewOrder, OT_LIMIT, SIDE_BUY, TIF_GTC};
use broker_wire_openapi::protobuf::Writer;
use broker_wire_openapi::{Conn, OpenApiClient};
use std::net::{TcpListener, TcpStream};
use std::thread;

fn acceptor(listener: TcpListener) {
    let (stream, _) = listener.accept().unwrap();
    let mut conn: Conn<TcpStream> = Conn::from_stream(stream);
    while let Ok(Some(pm)) = conn.recv() {
        match pm.payload_type {
            APPLICATION_AUTH_REQ => {
                conn.send(&ProtoMessage::new(APPLICATION_AUTH_RES, vec![]))
                    .unwrap();
            }
            ACCOUNT_AUTH_REQ => {
                conn.send(&ProtoMessage::new(ACCOUNT_AUTH_RES, vec![]))
                    .unwrap();
            }
            SUBSCRIBE_SPOTS_REQ => {
                let mut w = Writer::new();
                w.int64(2, 22).int64(3, 7720050).int64(4, 7720110); // symbolId, bid, ask
                conn.send(&ProtoMessage::new(SPOT_EVENT, w.finish()))
                    .unwrap();
            }
            NEW_ORDER_REQ => {
                let mut w = Writer::new();
                w.int64(2, 3); // executionType = 3 (ORDER_FILLED, illustrative)
                conn.send(&ProtoMessage::new(EXECUTION_EVENT, w.finish()))
                    .unwrap();
            }
            _ => {}
        }
    }
}

#[test]
fn openapi_client_auth_subscribe_order_flow() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let h = thread::spawn(move || acceptor(listener));

    let conn = Conn::connect(&addr).unwrap();
    let mut c = OpenApiClient::new(conn, 12345);

    c.application_auth("appid", "appsecret").unwrap();
    assert_eq!(
        c.pump().unwrap().unwrap().payload_type,
        APPLICATION_AUTH_RES
    );

    c.account_auth("token-xyz").unwrap();
    assert_eq!(c.pump().unwrap().unwrap().payload_type, ACCOUNT_AUTH_RES);

    c.subscribe_spots(&[22]).unwrap();
    let spot = c.pump().unwrap().unwrap();
    let se = SpotEvent::parse(&spot).unwrap();
    assert_eq!(se.symbol_id, 22);
    assert_eq!(se.bid, Some(7720050));

    c.new_order(NewOrder {
        ctid_trader_account_id: 0,
        symbol_id: 22,
        order_type: OT_LIMIT,
        side: SIDE_BUY,
        volume: 100000,
        limit_price: Some(75000.0),
        stop_price: None,
        tif: TIF_GTC,
        label: None,
    })
    .unwrap();
    let ev = c.pump().unwrap().unwrap();
    assert_eq!(ev.payload_type, EXECUTION_EVENT);

    // Close our end so the acceptor's blocking recv() sees EOF and exits its loop.
    drop(c);
    h.join().unwrap();
}

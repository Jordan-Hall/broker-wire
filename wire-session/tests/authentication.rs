//! Authentication and synchronization tests over loopback sockets with
//! synthetic credentials.

#![cfg(feature = "live")]

use broker_wire_codec::account::ACCOUNT_REC_SIZE;
use broker_wire_codec::cipher::{SessionCipher, startup_encrypt_default};
use broker_wire_codec::compression::make_compressed_payload;
use broker_wire_codec::frame::{COMPRESSED, FINAL, Frame};
use broker_wire_codec::keys::derive_session_key;
use broker_wire_codec::tlv::encode_tlvs;
use broker_wire_session::{LoginProfile, Session};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

const LOGIN: u64 = 12345;
const PASSWORD: &str = "SyntheticPassword";

const SERVER: &str = "SyntheticBroker-Demo";

fn profile() -> LoginProfile {
    profile_with_access(LOGIN, false, SERVER)
}

fn profile_with_access(login: u64, read_only: bool, server: &str) -> LoginProfile {
    LoginProfile::from_json(
        &serde_json::json!({
            "client_build":6182,"server_build":5830,"environment":"file=test-client\t",
            "account":{"login":login,"mode":"demo","read_only":read_only,"server":server}
        })
        .to_string(),
    )
    .unwrap()
}

fn program(words: &[u64]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn frame(socket: &mut TcpStream) -> Frame {
    let mut head = [0; 9];
    socket.read_exact(&mut head).unwrap();
    let size = i32::from_le_bytes(head[1..5].try_into().unwrap()) as usize;
    assert!(size < 8192);
    let mut body = vec![0; size];
    socket.read_exact(&mut body).unwrap();
    Frame::new(
        head[0],
        u16::from_le_bytes(head[5..7].try_into().unwrap()),
        u16::from_le_bytes(head[7..9].try_into().unwrap()),
        body,
    )
}

fn server(
    status: i32,
    returned_login: u64,
    wrong_sequence: bool,
) -> (String, thread::JoinHandle<()>) {
    server_exchange(status, returned_login, wrong_sequence, false, None)
}

fn server_exchange(
    status: i32,
    returned_login: u64,
    wrong_sequence: bool,
    subscription: bool,
    update: Option<(u64, i32)>,
) -> (String, thread::JoinHandle<()>) {
    server_with(
        status,
        returned_login,
        wrong_sequence,
        subscription,
        update,
        None,
    )
}

/// With `silent`, the broker completes synchronization, then keeps the
/// connection open and sends nothing for that long: a peer that vanished
/// without closing the socket.
fn server_with(
    status: i32,
    returned_login: u64,
    wrong_sequence: bool,
    subscription: bool,
    update: Option<(u64, i32)>,
    silent: Option<std::time::Duration>,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let worker = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let hello = frame(&mut socket);
        assert_eq!(hello.command, 0);
        let mut challenge = vec![0; 32];
        challenge[8..24].copy_from_slice(&[3; 16]);
        socket
            .write_all(
                &Frame::new(
                    0,
                    hello.sequence,
                    FINAL,
                    startup_encrypt_default(&challenge),
                )
                .pack(),
            )
            .unwrap();
        let auth = frame(&mut socket);
        assert_eq!(auth.command, 1);
        let mut result = vec![0; 44];
        result[24..26].copy_from_slice(&5830i16.to_le_bytes());
        result[26..28].copy_from_slice(&5830i16.to_le_bytes());
        result.extend(encode_tlvs(&[
            (7, vec![0; 16]),
            (
                0,
                SERVER.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            ),
            (28, program(&[113 << 11, 123, 456, 106 << 11, 0, 0])),
            (35, program(&[127 << 17, 654, 321, 114 << 17, 0, 0])),
        ]));
        socket
            .write_all(
                &Frame::new(1, auth.sequence, FINAL, startup_encrypt_default(&result)).pack(),
            )
            .unwrap();
        let sync = frame(&mut socket);
        assert_eq!(sync.command, 12);
        let key = derive_session_key(LOGIN, PASSWORD, &[0; 16]).unwrap();
        let mut rx = SessionCipher::new(&key).unwrap();
        let request = rx.decrypt(&sync.payload);
        let request_tags = broker_wire_codec::tlv::parse_tlvs(&request).unwrap();
        let values = broker_wire_codec::login::login_value_wrapper(
            LOGIN,
            6182,
            5830,
            &[3; 16],
            0x243 ^ broker_wire_codec::challenge::LOGIN_SEED ^ 0xc9d1_4005_0011,
            0x3cf ^ broker_wire_codec::challenge::LOGIN_SEED ^ 0xc9d1_4005_0011,
        );
        for (tag, expected) in [(88, values.tag88_value), (134, values.tag134_value)] {
            assert_eq!(
                request_tags.iter().find(|(t, _)| *t == tag).unwrap().1,
                expected
            );
        }
        let mut payload = status.to_le_bytes().to_vec();
        if status == 0 {
            payload.push(37);
            let mut account = vec![0; ACCOUNT_REC_SIZE];
            account[..8].copy_from_slice(&returned_login.to_le_bytes());
            account[1836..1844].copy_from_slice(&812.5f64.to_le_bytes());
            payload.extend(account);
        }
        let mut tx = SessionCipher::new(&key).unwrap();
        let seq = sync.sequence + u16::from(wrong_sequence);
        let first = tx.encrypt(&make_compressed_payload(&payload[..2]).unwrap());
        let last = tx.encrypt(&make_compressed_payload(&payload[2..]).unwrap());
        let mut wire = Frame::new(12, seq, COMPRESSED, first).pack();
        wire.extend(Frame::new(10, 0, FINAL, vec![]).pack());
        wire.extend(Frame::new(12, seq, COMPRESSED | FINAL, last).pack());
        if let Some(hold) = silent {
            socket.write_all(&wire).unwrap();
            thread::sleep(hold);
            return;
        }
        wire.extend(
            Frame::new(
                50,
                77,
                COMPRESSED | FINAL,
                tx.encrypt(&make_compressed_payload(b"next-message").unwrap()),
            )
            .pack(),
        );
        if let Some((login, flags)) = update {
            let mut body = vec![19];
            body.extend(1i32.to_le_bytes());
            body.extend([0; 216]);
            let mut account = vec![0; ACCOUNT_REC_SIZE];
            account[..8].copy_from_slice(&login.to_le_bytes());
            account[456..460].copy_from_slice(&flags.to_le_bytes());
            body.extend(account);
            wire.extend(Frame::new(55, 79, FINAL, tx.encrypt(&body)).pack());
        }
        socket.write_all(&wire).unwrap();
        if update.is_some() {
            let mut byte = [0];
            assert_eq!(
                socket.read(&mut byte).unwrap(),
                0,
                "client sent after account restriction"
            );
        }
        if subscription {
            let request = frame(&mut socket);
            assert_eq!(request.command, 105);
            assert_eq!(
                rx.decrypt(&request.payload),
                broker_wire_codec::subscription::make_subscription_payload(&[1, 51])
            );
            socket
                .write_all(&Frame::new(50, 78, FINAL, tx.encrypt(b"after-subscribe")).pack())
                .unwrap();
        }
    });
    (address, worker)
}

#[test]
fn read_only_profile_rejects_mutations_without_sending_or_advancing_cipher() {
    let (address, worker) = server_exchange(0, LOGIN, false, true, None);
    let mut session = Session::connect(address).unwrap();
    session.authenticate(LOGIN, PASSWORD, 6182).unwrap();
    session
        .synchronize(&profile_with_access(LOGIN, true, SERVER))
        .unwrap();
    assert_eq!(session.next_message().unwrap().payload, b"next-message");
    assert!(
        session
            .send_trade(&[0; 800])
            .unwrap_err()
            .to_string()
            .contains("read-only")
    );
    for command in [107, 108, 255] {
        assert!(
            session
                .send_request(command, &[0; 8])
                .unwrap_err()
                .to_string()
                .contains("read-only")
        );
    }
    // The server expects the next wire frame to be this subscription and decrypts it.
    session.subscribe(&[1, 51]).unwrap();
    assert_eq!(session.next_message().unwrap().payload, b"after-subscribe");
    worker.join().unwrap();
}

#[test]
fn idle_poll_preserves_both_ciphers_for_subscription_and_next_quote() {
    let (address, worker) = server_exchange(0, LOGIN, false, true, None);
    let mut session = Session::connect(address).unwrap();
    session.authenticate(LOGIN, PASSWORD, 6182).unwrap();
    session.synchronize(&profile()).unwrap();
    assert_eq!(session.next_message().unwrap().payload, b"next-message");
    assert!(
        session
            .poll_message(std::time::Duration::from_millis(20))
            .unwrap()
            .is_none()
    );
    assert_eq!(session.account().unwrap().balance, 812.5);
    session.subscribe(&[1, 51]).unwrap();
    assert_eq!(session.next_message().unwrap().payload, b"after-subscribe");
    worker.join().unwrap();
}

#[test]
fn compressed_fragments_produce_verified_account_and_preserve_cipher() {
    let (address, worker) = server(0, LOGIN, false);
    let mut session = Session::connect(address).unwrap();
    assert!(session.account().is_err());
    session.authenticate(LOGIN, PASSWORD, 6182).unwrap();
    assert!(session.account().is_err());
    assert!(
        session
            .synchronize(&profile_with_access(LOGIN + 1, false, SERVER))
            .err()
            .unwrap()
            .to_string()
            .contains("different account")
    );
    // The same numeric login on another server is a different account.
    assert!(
        session
            .synchronize(&profile_with_access(LOGIN, false, "AnotherBroker-Demo"))
            .is_err()
    );
    let sync = session.synchronize(&profile()).unwrap();
    assert_eq!(sync.account.login, LOGIN);
    assert_eq!(sync.account.balance, 812.5);
    assert_eq!(session.account().unwrap(), sync.account);
    assert_eq!(session.next_message().unwrap().payload, b"next-message");
    assert!(session.authenticate(LOGIN, PASSWORD, 6182).is_err());
    assert!(session.synchronize(&profile()).is_err());
    worker.join().unwrap();
    assert!(session.next_message().is_err());
    assert!(session.account().is_err());
}

#[test]
fn rejected_status_wrong_identity_and_wrong_sequence_never_become_ready() {
    for (status, login, wrong_sequence) in
        [(5, LOGIN, false), (0, LOGIN + 1, false), (0, LOGIN, true)]
    {
        let (address, worker) = server(status, login, wrong_sequence);
        let mut session = Session::connect(address).unwrap();
        session.authenticate(LOGIN, PASSWORD, 6182).unwrap();
        assert!(session.synchronize(&profile()).is_err());
        assert!(session.account().is_err());
        assert!(session.authenticate(LOGIN, PASSWORD, 6182).is_err());
        worker.join().unwrap();
    }
}

#[test]
fn malformed_profiles_are_rejected_without_echoing_their_contents() {
    for input in [
        "secret-invalid-json",
        r#"{"client_build":6182,"server_build":5830}"#,
    ] {
        let error = LoginProfile::from_json(input).unwrap_err();
        assert!(!error.to_string().contains(input));
    }
    assert!(!format!("{:?}", profile()).contains("file=test-client"));
}

#[test]
fn account_profiles_are_isolated_before_connecting() {
    use broker_wire_session::client::{Client, Config};
    let profile = profile();
    assert_eq!(profile.account_mode(LOGIN).unwrap(), "demo");
    let result = Client::connect(&Config {
        address: "not-a-socket-address".into(),
        login: LOGIN + 1,
        password: PASSWORD.into(),
        client_build: 6182,
        profile,
    });
    assert!(
        result
            .err()
            .unwrap()
            .to_string()
            .contains("different account")
    );
}

#[test]
fn foreign_account_update_invalidates_session_before_another_request() {
    let (address, worker) = server_exchange(0, LOGIN, false, false, Some((LOGIN + 1, 0)));
    let mut session = Session::connect(address).unwrap();
    session.authenticate(LOGIN, PASSWORD, 6182).unwrap();
    session.synchronize(&profile()).unwrap();
    session.next_message().unwrap();
    assert!(
        session
            .next_message()
            .unwrap_err()
            .to_string()
            .contains("authenticated login")
    );
    assert!(session.account().is_err());
    assert!(session.send_request(105, &[0; 8]).is_err());
    assert!(session.send_trade(&[0; 800]).is_err());
    drop(session);
    worker.join().unwrap();
}

#[test]
fn read_only_account_update_blocks_mutations_before_sending() {
    let (address, worker) = server_exchange(0, LOGIN, false, false, Some((LOGIN, 8)));
    let mut session = Session::connect(address).unwrap();
    session.authenticate(LOGIN, PASSWORD, 6182).unwrap();
    session.synchronize(&profile()).unwrap();
    session.next_message().unwrap();
    session.next_message().unwrap();
    assert!(session.is_read_only().unwrap());
    assert!(session.account().unwrap().is_read_only());
    assert!(session.send_request(107, &[0; 8]).is_err());
    assert!(session.send_trade(&[0; 800]).is_err());
    drop(session);
    worker.join().unwrap();
}

#[test]
fn invalid_client_state_cannot_submit_another_trade() {
    use broker_wire_session::client::{Client, Config};
    let (address, worker) = server_exchange(0, LOGIN, false, false, Some((LOGIN, 0)));
    let mut client = Client::connect(&Config {
        address,
        login: LOGIN,
        password: PASSWORD.into(),
        client_build: 6182,
        profile: profile(),
    })
    .unwrap();
    // The fake broker's next-message bytes are deliberately not a valid quote.
    assert!(client.poll(std::time::Duration::from_secs(1)).is_err());
    let mut trade = vec![0; 800];
    trade[..4].copy_from_slice(&1i32.to_le_bytes());
    assert!(
        client
            .trade(&trade)
            .err()
            .unwrap()
            .to_string()
            .contains("fresh synchronization")
    );
    drop(client);
    worker.join().unwrap();
}

#[test]
fn a_connection_that_goes_silent_is_declared_dead() {
    use broker_wire_session::client::{Client, Config};
    use std::time::{Duration, Instant};
    let (address, worker) = server_with(0, LOGIN, false, false, None, Some(Duration::from_secs(4)));
    let mut client = Client::connect(&Config {
        address,
        login: LOGIN,
        password: PASSWORD.into(),
        client_build: 6182,
        profile: profile(),
    })
    .unwrap();
    client.set_receive_deadline(Duration::from_millis(600));
    let started = Instant::now();
    let error = loop {
        match client.poll(Duration::from_millis(100)) {
            Ok(_) => assert!(
                started.elapsed() < Duration::from_secs(3),
                "silence was never noticed"
            ),
            Err(e) => break e,
        }
    };
    assert!(error.to_string().contains("sent nothing"), "{error}");
    // The socket is still open on the broker side; the client must not wait for it.
    assert!(started.elapsed() < Duration::from_secs(3));
    let mut trade = vec![0; 800];
    trade[..4].copy_from_slice(&1i32.to_le_bytes());
    assert!(
        client
            .trade(&trade)
            .err()
            .unwrap()
            .to_string()
            .contains("fresh synchronization")
    );
    drop(client);
    worker.join().unwrap();
}

#[test]
fn rejected_authentication_retains_only_safe_structural_diagnostics() {
    for status in [11i32, 1003] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            peer.set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            let hello = frame(&mut peer);
            let mut challenge = vec![0; 32];
            challenge[8..24].copy_from_slice(&[3; 16]);
            peer.write_all(
                &Frame::new(
                    0,
                    hello.sequence,
                    FINAL,
                    startup_encrypt_default(&challenge),
                )
                .pack(),
            )
            .unwrap();
            let auth = frame(&mut peer);
            assert_eq!(auth.command, 1);
            let mut result = vec![0; 44];
            result[4..8].copy_from_slice(&status.to_le_bytes());
            result[24..26].copy_from_slice(&5830i16.to_le_bytes());
            result[26..28].copy_from_slice(&5829i16.to_le_bytes());
            result.extend(encode_tlvs(&[
                (7, vec![0; 16]),
                (28, b"synthetic private program".to_vec()),
                (35, vec![9; 24]),
            ]));
            peer.write_all(
                &Frame::new(1, auth.sequence, FINAL, startup_encrypt_default(&result)).pack(),
            )
            .unwrap();
            assert_eq!(
                peer.read(&mut [0]).unwrap(),
                0,
                "no frame may follow failed authentication"
            );
        });
        let mut session = Session::connect(address).unwrap();
        assert!(session.authenticate(LOGIN, PASSWORD, 6182).is_err());
        let summary = session
            .auth_summary()
            .expect("refusal summary was discarded");
        assert_eq!(summary.status, status);
        assert_eq!((summary.server_build, summary.record_build), (5830, 5829));
        assert_eq!(summary.certificate_required, status == 1003);
        assert_eq!(summary.tags, vec![(7, 16), (28, 25), (35, 24)]);
        assert!(!format!("{summary:?}").contains("private program"));
        assert!(session.synchronize(&profile()).is_err());
        assert!(session.account().is_err());
        assert!(session.send_request(10, &[]).is_err());
        drop(session);
        worker.join().unwrap();
    }
}

#[test]
fn unsupported_or_mismatched_client_build_is_rejected_before_dialing() {
    use broker_wire_session::client::{Client, Config};
    use broker_wire_session::endpoints::EndpointPool;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap().to_string();
    for (configured_build, profile_build) in [(6181, 6182), (6182, 6181), (6181, 6181)] {
        let mut profile = profile();
        profile.client_build = profile_build;
        let config = Config {
            address: address.clone(),
            login: LOGIN,
            password: PASSWORD.into(),
            client_build: configured_build,
            profile,
        };
        let error = Client::connect(&config).expect_err("unsupported build connected");
        assert!(error.to_string().contains("supported client build 6182"));
        let mut endpoints = EndpointPool::new(&address).unwrap();
        let error = Client::connect_with_endpoints(&config, &mut endpoints)
            .expect_err("unsupported build used retained endpoints");
        assert!(error.to_string().contains("supported client build 6182"));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

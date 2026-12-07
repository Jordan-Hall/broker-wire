# broker-wire-fix

[![crates.io](https://img.shields.io/crates/v/broker-wire-fix.svg)](https://crates.io/crates/broker-wire-fix)
[![docs.rs](https://img.shields.io/docsrs/broker-wire-fix)](https://docs.rs/broker-wire-fix)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE)

Zero-dependency Rust **FIX 4.4** and **FIX 5.0 SP2** (over FIXT.1.1) protocol
engine: session state machine, stream framer, market-data codec and
order/execution-report builder. Part of the
[`broker-wire`](https://crates.io/crates/broker-wire) SDK.

> **Disclaimer:** Independent, unofficial, unapproved open-source library. Not
> affiliated with, endorsed by, approved by, or supported by FIX Protocol Ltd
> (`FIX`) or any broker. All trademarks belong to their respective owners. You
> are responsible for complying with your broker's Terms of Service.

## Part of the broker-wire family

| Crate | Purpose |
|---|---|
| [`broker-wire`](https://crates.io/crates/broker-wire) · [docs](https://docs.rs/broker-wire) | Umbrella SDK |
| [`broker-wire-codec`](https://crates.io/crates/broker-wire-codec) · [docs](https://docs.rs/broker-wire-codec) | MT5-compatible binary codecs |
| [`broker-wire-session`](https://crates.io/crates/broker-wire-session) · [docs](https://docs.rs/broker-wire-session) | Blocking direct TCP client |
| [`broker-wire-webterm`](https://crates.io/crates/broker-wire-webterm) · [docs](https://docs.rs/broker-wire-webterm) | Async WebSocket gateway client |
| **`broker-wire-fix`** (this crate) · [docs](https://docs.rs/broker-wire-fix) | FIX 4.4 / 5.0 SP2 engine |
| [`broker-wire-openapi`](https://crates.io/crates/broker-wire-openapi) · [docs](https://docs.rs/broker-wire-openapi) | cTrader Open API-compatible protobuf client |

Source: <https://github.com/Jordan-Hall/broker-wire>

## Install

```toml
[dependencies]
broker-wire-fix = "1.0"
```

## Quick start

`Session` owns sequence numbers and headers; it only builds and consumes
bytes, so you choose the transport.

```rust
use broker_wire_fix::{FixVersion, Session};

let mut session = Session::new(FixVersion::Fix44, "MY_SENDER", "BROKER_TARGET", 30);

// Bytes to write to a TCP/TLS stream.
let logon: Vec<u8> = session.logon(Some("user"), Some("password"));
assert!(!logon.is_empty());

// Feed every inbound frame back in. A returned buffer is a reply you must
// send (for example a heartbeat answering a test request).
// if let Some(reply) = session.on_inbound(&raw_frame) { socket.write_all(&reply)?; }
```

Over a stream, `FixClient` wires a `Session` to a `FixConn`:

```rust,ignore
use broker_wire_fix::connector::FixConn;
use broker_wire_fix::{FixClient, FixVersion, Session};

let conn = FixConn::connect("fix.example-broker.com:5201")?;
let session = Session::new(FixVersion::Fix44, "MY_SENDER", "BROKER_TARGET", 30);
let mut client = FixClient::new(session, conn);
client.logon(Some("user"), Some("password"))?;
while let Some(message) = client.pump()? {
    // handle ExecutionReports, market data, session messages
}
```

## What is covered

- **Session layer**: Logon, Heartbeat, TestRequest, ResendRequest, Logout with
  sequence-number tracking.
- **Application layer**: Market, Limit, Stop, Stop-Limit, Cancel and
  Cancel/Replace orders; `ExecutionReport` (`35=8`) and `OrderCancelReject`
  (`35=9`) parsing; market-data subscriptions.
- **Transport agnostic**: any `std::io::Read + Write` stream (TCP or TLS).
- **Zero dependencies**: Rust standard library only.

## License

Licensed under the [MIT License](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE).

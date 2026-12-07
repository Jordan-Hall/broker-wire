# broker-wire-openapi

[![crates.io](https://img.shields.io/crates/v/broker-wire-openapi.svg)](https://crates.io/crates/broker-wire-openapi)
[![docs.rs](https://img.shields.io/docsrs/broker-wire-openapi)](https://docs.rs/broker-wire-openapi)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE)

Zero-dependency Rust Protocol Buffers (proto3) framing codec, message
envelope, spot market-data parser and blocking client for **cTrader Open
API**-compatible protobuf-over-TLS retail broker gateways. Part of the
[`broker-wire`](https://crates.io/crates/broker-wire) SDK.

> **Disclaimer:** Independent, unofficial, unapproved open-source library. Not
> affiliated with, endorsed by, approved by, or supported by Spotware Systems
> Ltd (`cTrader`) or any broker. All trademarks belong to their respective
> owners. You are responsible for complying with your broker's Terms of
> Service.

## Part of the broker-wire family

| Crate | Purpose |
|---|---|
| [`broker-wire`](https://crates.io/crates/broker-wire) · [docs](https://docs.rs/broker-wire) | Umbrella SDK |
| [`broker-wire-codec`](https://crates.io/crates/broker-wire-codec) · [docs](https://docs.rs/broker-wire-codec) | MT5-compatible binary codecs |
| [`broker-wire-session`](https://crates.io/crates/broker-wire-session) · [docs](https://docs.rs/broker-wire-session) | Blocking direct TCP client |
| [`broker-wire-webterm`](https://crates.io/crates/broker-wire-webterm) · [docs](https://docs.rs/broker-wire-webterm) | Async WebSocket gateway client |
| [`broker-wire-fix`](https://crates.io/crates/broker-wire-fix) · [docs](https://docs.rs/broker-wire-fix) | FIX 4.4 / 5.0 SP2 engine |
| **`broker-wire-openapi`** (this crate) · [docs](https://docs.rs/broker-wire-openapi) | cTrader Open API-compatible protobuf client |

Source: <https://github.com/Jordan-Hall/broker-wire>

## Install

```toml
[dependencies]
broker-wire-openapi = "0.1"
```

## Quick start

Messages are a `ProtoMessage` envelope with a 4-byte length prefix. Encoding
needs no connection:

```rust
use broker_wire_openapi::{Framer, ProtoMessage};

let msg = ProtoMessage::new(2100, vec![]).with_id("req-1");
let bytes = msg.encode_framed();

// Re-frame bytes arriving from a socket, in any chunking.
let mut framer = Framer::new();
framer.push(&bytes);
```

Over a stream (TLS in production, TCP in tests), `OpenApiClient` runs the
authorization handshake and trading calls. You supply the OAuth client id,
secret and access token.

```rust,ignore
use broker_wire_openapi::{Conn, OpenApiClient};

let conn = Conn::connect("openapi.example-broker.com:5035")?;
let mut client = OpenApiClient::new(conn, ctid_trader_account_id);
client.application_auth(&client_id, &client_secret)?;
client.account_auth(&access_token)?;
client.subscribe_spots(&[symbol_id])?;
while let Some(message) = client.pump()? {
    // spot ticks, execution events, heartbeats
}
```

## What is covered

- **Envelope and framing**: `ProtoMessage` plus a zero-allocation `Framer`
  iterator.
- **Session**: application and account authorization.
- **Market data**: spot price subscriptions and parsing.
- **Trading**: market, limit, stop and stop-limit orders; order and position
  amendments; cancellations; partial and full closes; execution event parsing.
- **Transport agnostic**: any `std::io::Read + Write` stream.
- **Zero dependencies**: self-contained proto3 encoder/decoder.

## License

Licensed under the [MIT License](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE).

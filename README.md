# broker-wire

[![CI](https://github.com/Jordan-Hall/broker-wire/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/Jordan-Hall/broker-wire/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/broker-wire.svg)](https://crates.io/crates/broker-wire)
[![docs.rs](https://img.shields.io/docsrs/broker-wire)](https://docs.rs/broker-wire)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![MSRV](https://img.shields.io/badge/rustc-1.88%2B-orange.svg)](Cargo.toml)

Independent, MIT-licensed Rust SDK for talking to retail brokers over the
wire: **MT5-compatible** direct TCP and web-gateway sessions, **FIX 4.4 /
5.0 SP2**, and **cTrader Open API**-compatible protobuf/TLS connections. Each
protocol is its own crate, so you depend only on the brokers you need.

> **Disclaimer:** This project is an independent, unofficial, unapproved
> open-source **protocol reimplementation** written from scratch in Rust for
> wire-level interoperability. It contains no vendor source code, binaries, or
> proprietary assets, and is **not affiliated with, endorsed by, approved by,
> sponsored by, or supported by** MetaQuotes Ltd (`MT5` / `MetaTrader 5`),
> Spotware Systems Ltd (`cTrader`), FIX Protocol Ltd (`FIX`), or any brokerage.
> All trademarks belong to their respective owners and are used solely to
> describe interoperability. Users are solely responsible for complying with
> their broker's and platform provider's Terms of Service. See
> [NOTICE.md](NOTICE.md).

## Crates

One crate per broker protocol, plus an umbrella SDK that re-exports them
behind Cargo features.

| Crate | Broker protocol | crates.io | docs.rs | Source |
|---|---|---|---|---|
| **`broker-wire`** | Umbrella SDK (feature flags + `prelude`) | [![crates.io](https://img.shields.io/crates/v/broker-wire.svg)](https://crates.io/crates/broker-wire) | [docs](https://docs.rs/broker-wire) | [`wire-sdk/`](wire-sdk) |
| **`broker-wire-codec`** | MT5-compatible binary codecs (framing, auth, compression, quotes, bars, ticks, depth, margin, trade requests); native + `wasm32` | [![crates.io](https://img.shields.io/crates/v/broker-wire-codec.svg)](https://crates.io/crates/broker-wire-codec) | [docs](https://docs.rs/broker-wire-codec) | [`wire-codec/`](wire-codec) |
| **`broker-wire-session`** | MT5-compatible blocking direct TCP client | [![crates.io](https://img.shields.io/crates/v/broker-wire-session.svg)](https://crates.io/crates/broker-wire-session) | [docs](https://docs.rs/broker-wire-session) | [`wire-session/`](wire-session) |
| **`broker-wire-webterm`** | MT5-compatible async WebSocket gateway client + `wasm32` browser codec | [![crates.io](https://img.shields.io/crates/v/broker-wire-webterm.svg)](https://crates.io/crates/broker-wire-webterm) | [docs](https://docs.rs/broker-wire-webterm) | [`wire-webterm/`](wire-webterm) |
| **`broker-wire-fix`** | FIX 4.4 / 5.0 SP2 over FIXT.1.1 engine, zero dependencies | [![crates.io](https://img.shields.io/crates/v/broker-wire-fix.svg)](https://crates.io/crates/broker-wire-fix) | [docs](https://docs.rs/broker-wire-fix) | [`wire-fix/`](wire-fix) |
| **`broker-wire-openapi`** | cTrader Open API-compatible protobuf/TLS client, zero dependencies | [![crates.io](https://img.shields.io/crates/v/broker-wire-openapi.svg)](https://crates.io/crates/broker-wire-openapi) | [docs](https://docs.rs/broker-wire-openapi) | [`wire-openapi/`](wire-openapi) |

```mermaid
flowchart TD
    SDK[broker-wire] --> CODEC[broker-wire-codec]
    SDK --> FIX[broker-wire-fix]
    SDK --> OAPI[broker-wire-openapi]
    SDK -.optional.-> SESSION[broker-wire-session]
    SDK -.optional.-> WEB[broker-wire-webterm]
    SESSION --> CODEC
    WEB --> CODEC
```

## Install

```toml
[dependencies]
# Default features: codec + fix + openapi. Pure Rust, no network I/O.
broker-wire = "1.0"

# Everything, including the TCP session and WebSocket gateway clients.
broker-wire = { version = "1.0", features = ["full"] }

# Or depend on exactly one protocol.
broker-wire-fix = "1.0"
```

| Feature | Enables | Default |
|---|---|---|
| `codec` | `broker-wire-codec` | yes |
| `fix` | `broker-wire-fix` | yes |
| `openapi` | `broker-wire-openapi` | yes |
| `session` | `broker-wire-session` (offline types) | no |
| `session-live` | `session` plus the live TCP connection | no |
| `webterm` | `broker-wire-webterm` | no |
| `full` | `codec`, `fix`, `openapi`, `session`, `webterm` | no |

Network I/O is always opt-in. The default build never opens a socket.

## Quick start

Check which protocols your build includes:

```rust
use broker_wire::ProtocolKind;

let available = broker_wire::enabled_protocols();
assert!(available.contains(&ProtocolKind::Fix));
```

Build a FIX logon and an order (FIX 4.4, no I/O):

```rust
use broker_wire::fix::{FixVersion, Session};

let mut session = Session::new(FixVersion::Fix44, "MY_SENDER", "BROKER_TARGET", 30);
let logon_bytes: Vec<u8> = session.logon(Some("user"), Some("password"));
// Write `logon_bytes` to any TCP/TLS stream, then feed replies to
// `session.on_inbound(..)`.
```

Frame cTrader Open API messages from a byte stream:

```rust
use broker_wire::openapi::{Framer, ProtoMessage};

let mut framer = Framer::new();
// framer.push(&bytes_from_socket);
// while let Some(frame) = framer.next() { let msg = ProtoMessage::decode(&frame)?; }
```

Each crate's README has a longer walkthrough:
[`broker-wire-fix`](wire-fix/README.md),
[`broker-wire-openapi`](wire-openapi/README.md),
[`broker-wire-codec`](wire-codec/README.md),
[`broker-wire-session`](wire-session/README.md) and
[`broker-wire-webterm`](wire-webterm/README.md).

## Direct TCP session

Enable `broker-wire-session/live` explicitly; the default build performs no
network I/O. Credentials and connection profiles belong in local
configuration, never in source control.

```rust,ignore
let profile = broker_wire_session::LoginProfile::from_json(&profile_json)?;
let mut session = broker_wire_session::Session::connect(address)?;
session.authenticate(login, &password, profile.client_build)?;
let sync = session.synchronize(&profile)?;
println!("balance {}", sync.account.balance);
```

See [`wire-session/README.md`](wire-session/README.md) for authentication
boundaries, the profile schema, keepalive/reconnect behaviour and runtime
limits.

## Development

```sh
cargo test --locked -p broker-wire-codec -p broker-wire-session -p broker-wire-fix -p broker-wire-openapi --features broker-wire-session/live
cargo test --locked -p broker-wire-webterm --lib
cargo clippy --workspace --all-targets -- -D warnings
```

All tests use synthetic credentials, synthetic conformance fixtures and
loopback sockets. CI runs format, clippy, Linux/macOS/Windows tests, a
`wasm32` check and an MSRV (1.88) build on every push to `master`.

## Contributing

Issues and pull requests are welcome at
<https://github.com/Jordan-Hall/broker-wire>. Please run `cargo fmt`, clippy
and the tests above before opening a PR. Never include credentials, real
account data or third-party code.

## Licence and trademarks

Licensed under the [MIT License](LICENSE). This project is independent and not
affiliated with or endorsed by any platform vendor or broker. See
[NOTICE.md](NOTICE.md).

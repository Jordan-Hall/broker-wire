# broker-wire

[![crates.io](https://img.shields.io/crates/v/broker-wire.svg)](https://crates.io/crates/broker-wire)
[![docs.rs](https://img.shields.io/docsrs/broker-wire)](https://docs.rs/broker-wire)
[![CI](https://github.com/Jordan-Hall/broker-wire/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/Jordan-Hall/broker-wire/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE)

Unified, MIT-licensed Rust SDK for multi-broker wire protocols: **MT5-compatible**
direct TCP and WebSocket sessions, **FIX 4.4 / 5.0 SP2**, and **cTrader Open
API**-compatible protobuf/TLS gateways. One crate per protocol, re-exported
here behind Cargo features.

> **Disclaimer:** Independent, unofficial, unapproved open-source protocol
> reimplementation. Not affiliated with, endorsed by, approved by, or supported
> by MetaQuotes Ltd (`MT5` / `MetaTrader 5`), Spotware Systems Ltd (`cTrader`),
> FIX Protocol Ltd (`FIX`), or any broker. All trademarks belong to their
> respective owners and are referenced solely to describe interoperability. You
> are responsible for complying with your broker's Terms of Service.

## The crates

| Crate | Feature | crates.io | docs.rs | What it is |
|---|---|---|---|---|
| **`broker-wire`** (this crate) | n/a | [![](https://img.shields.io/crates/v/broker-wire.svg)](https://crates.io/crates/broker-wire) | [docs](https://docs.rs/broker-wire) | Umbrella SDK and `prelude` |
| `broker-wire-codec` | `codec` (default) | [![](https://img.shields.io/crates/v/broker-wire-codec.svg)](https://crates.io/crates/broker-wire-codec) | [docs](https://docs.rs/broker-wire-codec) | Offline MT5-compatible binary codecs (native + `wasm32`) |
| `broker-wire-fix` | `fix` (default) | [![](https://img.shields.io/crates/v/broker-wire-fix.svg)](https://crates.io/crates/broker-wire-fix) | [docs](https://docs.rs/broker-wire-fix) | FIX 4.4 / 5.0 SP2 / FIXT.1.1 engine, zero dependencies |
| `broker-wire-openapi` | `openapi` (default) | [![](https://img.shields.io/crates/v/broker-wire-openapi.svg)](https://crates.io/crates/broker-wire-openapi) | [docs](https://docs.rs/broker-wire-openapi) | cTrader Open API-compatible protobuf/TLS client, zero dependencies |
| `broker-wire-session` | `session`, `session-live` | [![](https://img.shields.io/crates/v/broker-wire-session.svg)](https://crates.io/crates/broker-wire-session) | [docs](https://docs.rs/broker-wire-session) | Blocking MT5-compatible direct TCP client |
| `broker-wire-webterm` | `webterm` | [![](https://img.shields.io/crates/v/broker-wire-webterm.svg)](https://crates.io/crates/broker-wire-webterm) | [docs](https://docs.rs/broker-wire-webterm) | Async MT5-compatible WebSocket client + `wasm32` codec |

Source and issues: <https://github.com/Jordan-Hall/broker-wire>

## Installation

```toml
[dependencies]
# Default: codec + fix + openapi (lightweight, pure Rust, no network I/O)
broker-wire = "1.0"

# Everything, including the TCP session and WebSocket gateway clients
broker-wire = { version = "1.0", features = ["full"] }

# Real sockets for the direct TCP session
broker-wire = { version = "1.0", features = ["session-live"] }
```

## Quick start

```rust
use broker_wire::ProtocolKind;

let available = broker_wire::enabled_protocols();
assert!(available.contains(&ProtocolKind::Fix));
```

```rust
use broker_wire::fix::{FixVersion, Session};

let mut session = Session::new(FixVersion::Fix44, "MY_SENDER", "BROKER_TARGET", 30);
let logon: Vec<u8> = session.logon(Some("user"), Some("password"));
assert!(!logon.is_empty());
```

For per-protocol walkthroughs see the READMEs of
[`broker-wire-fix`](https://crates.io/crates/broker-wire-fix),
[`broker-wire-openapi`](https://crates.io/crates/broker-wire-openapi),
[`broker-wire-codec`](https://crates.io/crates/broker-wire-codec),
[`broker-wire-session`](https://crates.io/crates/broker-wire-session) and
[`broker-wire-webterm`](https://crates.io/crates/broker-wire-webterm).

## License

Licensed under the [MIT License](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE).

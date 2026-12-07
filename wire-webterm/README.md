# broker-wire-webterm

[![crates.io](https://img.shields.io/crates/v/broker-wire-webterm.svg)](https://crates.io/crates/broker-wire-webterm)
[![docs.rs](https://img.shields.io/docsrs/broker-wire-webterm)](https://docs.rs/broker-wire-webterm)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE)

Async **MT5-compatible** WebSocket web-gateway client
(`wss://host:443/terminal`) and `wasm32` browser codec. Part of the
[`broker-wire`](https://crates.io/crates/broker-wire) SDK.

> **Disclaimer:** Independent, unofficial, unapproved open-source protocol
> reimplementation. Not affiliated with, endorsed by, approved by, or supported
> by MetaQuotes Ltd (`MT5` / `MetaTrader 5`) or any broker. All trademarks
> belong to their respective owners. You are responsible for complying with
> your broker's Terms of Service.

## Part of the broker-wire family

| Crate | Purpose |
|---|---|
| [`broker-wire`](https://crates.io/crates/broker-wire) · [docs](https://docs.rs/broker-wire) | Umbrella SDK |
| [`broker-wire-codec`](https://crates.io/crates/broker-wire-codec) · [docs](https://docs.rs/broker-wire-codec) | MT5-compatible binary codecs |
| [`broker-wire-session`](https://crates.io/crates/broker-wire-session) · [docs](https://docs.rs/broker-wire-session) | Blocking direct TCP client |
| **`broker-wire-webterm`** (this crate) · [docs](https://docs.rs/broker-wire-webterm) | Async WebSocket gateway client |
| [`broker-wire-fix`](https://crates.io/crates/broker-wire-fix) · [docs](https://docs.rs/broker-wire-fix) | FIX 4.4 / 5.0 SP2 engine |
| [`broker-wire-openapi`](https://crates.io/crates/broker-wire-openapi) · [docs](https://docs.rs/broker-wire-openapi) | cTrader Open API-compatible protobuf client |

Source: <https://github.com/Jordan-Hall/broker-wire>

## Install

```toml
[dependencies]
broker-wire-webterm = "1.0"
```

```powershell
$env:WIRE_ACCOUNT=...; $env:WIRE_PASSWORD=...; $env:WIRE_SERVER=ExampleBroker-Demo
$env:WIRE_DIRECTORY_URL=...; $env:WIRE_DIRECTORY_CODE=...
cargo run -p broker-wire-webterm --bin webterm-probe
```

Directory lookups require either an explicit `DirectoryConfig` (passed to
`Session::with_directory` / `Client::connect_with_directory`) or the
`WIRE_DIRECTORY_URL` and `WIRE_DIRECTORY_CODE` environment variables. You can
also connect directly to a known host with `Client::connect_via`.

TLS uses **rustls** only (no OpenSSL), so the crate cross-compiles cleanly to
Android and other targets:

```powershell
cargo ndk -t arm64-v8a --platform 26 check -p broker-wire-webterm
```

## Layers

`Client` owns a single WebSocket connection on the server clock. `Session`
manages automatic reconnection, login backoff, UTC conversion, symbol
specification loading, and account-currency tick value derivation.

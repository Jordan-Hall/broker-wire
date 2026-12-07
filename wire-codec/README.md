# broker-wire-codec

[![crates.io](https://img.shields.io/crates/v/broker-wire-codec.svg)](https://crates.io/crates/broker-wire-codec)
[![docs.rs](https://img.shields.io/docsrs/broker-wire-codec)](https://docs.rs/broker-wire-codec)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE)

Offline **MT5-compatible** binary wire-protocol codecs for direct retail
broker sessions, targeting native platforms and `wasm32-unknown-unknown`.
Part of the [`broker-wire`](https://crates.io/crates/broker-wire) SDK.

> **Disclaimer:** Independent, unofficial, unapproved open-source protocol
> reimplementation. Not affiliated with, endorsed by, approved by, or supported
> by MetaQuotes Ltd (`MT5` / `MetaTrader 5`) or any broker. All trademarks
> belong to their respective owners. You are responsible for complying with
> your broker's Terms of Service.

## Part of the broker-wire family

| Crate | Purpose |
|---|---|
| [`broker-wire`](https://crates.io/crates/broker-wire) · [docs](https://docs.rs/broker-wire) | Umbrella SDK |
| **`broker-wire-codec`** (this crate) · [docs](https://docs.rs/broker-wire-codec) | MT5-compatible binary codecs |
| [`broker-wire-session`](https://crates.io/crates/broker-wire-session) · [docs](https://docs.rs/broker-wire-session) | Blocking direct TCP client built on this crate |
| [`broker-wire-webterm`](https://crates.io/crates/broker-wire-webterm) · [docs](https://docs.rs/broker-wire-webterm) | Async WebSocket gateway client + `wasm32` codec |
| [`broker-wire-fix`](https://crates.io/crates/broker-wire-fix) · [docs](https://docs.rs/broker-wire-fix) | FIX 4.4 / 5.0 SP2 engine |
| [`broker-wire-openapi`](https://crates.io/crates/broker-wire-openapi) · [docs](https://docs.rs/broker-wire-openapi) | cTrader Open API-compatible protobuf client |

Source: <https://github.com/Jordan-Hall/broker-wire>

## Install

```toml
[dependencies]
broker-wire-codec = "0.1"
```

## What is inside

- **Framing and reassembly**: frame parser that handles records crossing frame
  boundaries.
- **Handshake and authentication**: an offline state machine producing hello,
  password authentication, optional certificate continuation and
  synchronization frames.
- **Ciphers and compression**: independent directional session ciphers, plus
  LZO1X and DEFLATE decompression with strict inflation budgets.
- **Records**: account, order, position, symbol and deal parsing; live quotes;
  bar and tick history; market depth; margin math.
- **Trade requests**: signed trade request construction.

## Design rules

- **Zero network I/O.** Pure state machines and codecs; bring your own socket.
  The blocking TCP client lives in
  [`broker-wire-session`](https://crates.io/crates/broker-wire-session).
- **Safety boundaries.** Explicit `live` feature gate, strict allocation and
  inflation budgets, zeroized secret key material.
- **Browser ready.** Compiles to `wasm32-unknown-unknown` with `wasm-bindgen`
  bindings.

See [`AUTH.md`](https://github.com/Jordan-Hall/broker-wire/blob/master/wire-codec/AUTH.md)
and [`STATUS.md`](https://github.com/Jordan-Hall/broker-wire/blob/master/wire-codec/STATUS.md)
for the protocol state machines and wire coverage.

## License

Licensed under the [MIT License](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE).

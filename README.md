# broker-wire

Independent MIT-licensed Rust multi-broker wire-protocol SDK and standalone
protocol crates for **MT5-compatible** direct TCP & web-gateway sessions,
**FIX 4.4 / 5.0 SP2**, and **cTrader Open API**-compatible protobuf/TLS
connections.

> **Disclaimer:** This project is an independent, unofficial, unapproved
> open-source **protocol reimplementation** written from scratch in Rust for
> wire-level interoperability. It contains no vendor source code, binaries, or
> proprietary assets, and is **not affiliated with, endorsed by, approved by,
> sponsored by, or supported by** MetaQuotes Ltd (`MT5` / `MetaTrader 5`),
> Spotware Systems Ltd (`cTrader`), FIX Protocol Ltd (`FIX`), or any brokerage.
> All trademarks belong to their respective owners and are used solely to
> describe interoperability. Users are solely responsible for ensuring
> compliance with their broker's and platform provider's Terms of Service. See
> [NOTICE.md](NOTICE.md).

| Crate | Purpose |
|---|---|
| `broker-wire` (`wire-sdk/`) | Unified umbrella SDK crate with feature flags (`codec`, `fix`, `openapi`, `session`, `webterm`, `full`) and `prelude` |
| `broker-wire-codec` (`wire-codec/`) | Offline MT5-compatible binary wire-protocol codecs for framing, auth, LZO1X/DEFLATE compression, account records, quotes, bars, ticks, depth, margin math, and signed trade requests (native + `wasm32`) |
| `broker-wire-session` (`wire-session/`) | Blocking MT5-compatible direct TCP client for synchronized account state, live quotes, bar/tick/deal/order history, depth deltas, and correlated trade execution |
| `broker-wire-webterm` (`wire-webterm/`) | Async MT5-compatible WebSocket web-gateway client and `wasm32` browser codec |
| `broker-wire-fix` (`wire-fix/`) | Zero-dependency FIX 4.4 / 5.0 SP2 / FIXT.1.1 protocol engine, session state machine, framing, and order/execution report codec |
| `broker-wire-openapi` (`wire-openapi/`) | Zero-dependency cTrader Open API-compatible Protobuf/TLS framing codec, spot market data, and order/execution client |

## Direct TCP session

Enable `broker-wire-session/live` explicitly; the default build performs no network
I/O. Credentials and connection profiles belong in local configuration, never
in source control.

```rust,no_run
let profile = broker_wire_session::LoginProfile::from_json(&profile_json)?;
let mut session = broker_wire_session::Session::connect(address)?;
session.authenticate(login, &password, profile.client_build)?;
let sync = session.synchronize(&profile)?;
println!("balance {}", sync.account.balance);
```

See [`wire-session/README.md`](wire-session/README.md) for authentication
boundaries, profile schema, keepalive/reconnect behavior, and runtime limits.

## Verification

```powershell
cargo test --locked -p broker-wire-codec -p broker-wire-session -p broker-wire-fix -p broker-wire-openapi --features broker-wire-session/live -j1
cargo test --locked -p broker-wire-webterm --lib -j1
```

All tests use synthetic credentials, synthetic conformance fixtures, and
loopback sockets.

## Licence and trademarks

Licensed under the [MIT License](LICENSE). This project is independent and not
affiliated with or endorsed by any platform vendor or broker. See
[NOTICE.md](NOTICE.md).

# wire-webterm (`broker-wire-webterm`)

Async MT5-compatible WebSocket web-gateway client (`wss://host:443/terminal`)
and `wasm32` browser codec.

> **Disclaimer:** Independent, unofficial, unapproved open-source library. Not
> affiliated with, endorsed by, approved by, or supported by MetaQuotes Ltd
> (`MT5` / `MetaTrader 5`) or any broker. All trademarks belong to their
> respective owners.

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

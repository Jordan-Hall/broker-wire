# broker-wire

Unified, MIT-licensed Rust SDK for multi-broker wire protocols — covering
**MT5-compatible** direct TCP & WebSocket sessions, **FIX 4.4 / 5.0 SP2**,
and **cTrader Open API**-compatible protobuf/TLS gateways.

> **Disclaimer:** Independent, unofficial, unapproved open-source SDK. Not
> affiliated with, endorsed by, approved by, or supported by MetaQuotes Ltd
> (`MT5` / `MetaTrader 5`), Spotware Systems Ltd (`cTrader`), FIX Protocol Ltd
> (`FIX`), or any broker. All trademarks belong to their respective owners and
> are referenced solely to describe interoperability.

## Installation

Add the umbrella SDK crate with the broker protocols you need:

```toml
[dependencies]
# Default: codec + fix + openapi (lightweight, pure Rust)
broker-wire = "0.1"

# Or enable all broker transports (adds TCP session + async WebSocket gateway)
broker-wire = { version = "0.1", features = ["full"] }
```

Or depend directly on any individual broker crate:

| Crate | Feature in `broker-wire` | Description |
|---|---|---|
| `broker-wire-codec` | `codec` (default) | Offline MT5-compatible binary wire-protocol codecs (native + `wasm32`) |
| `broker-wire-fix` | `fix` (default) | Zero-dependency FIX 4.4 / 5.0 SP2 / FIXT.1.1 protocol engine |
| `broker-wire-openapi` | `openapi` (default) | Zero-dependency cTrader Open API-compatible Protobuf/TLS broker client |
| `broker-wire-session` | `session` / `session-live` | Blocking MT5-compatible direct TCP broker session client |
| `broker-wire-webterm` | `webterm` | Async MT5-compatible WebSocket web-gateway client + `wasm32` codec |

## License

Licensed under the [MIT License](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE).

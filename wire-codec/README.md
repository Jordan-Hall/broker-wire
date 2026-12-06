# broker-wire-codec

Offline MT5-compatible binary wire-protocol codecs for direct retail broker
sessions, targeting both native platforms and `wasm32-unknown-unknown`.

> **Disclaimer:** Independent, unofficial, unapproved open-source library. Not
> affiliated with, endorsed by, approved by, or supported by MetaQuotes Ltd
> (`MT5` / `MetaTrader 5`) or any broker. All trademarks belong to their
> respective owners.

## Features

- **Zero network I/O:** Pure state machines and binary codecs for framing,
  reassembly, handshake authentication, session ciphering, LZO1X/DEFLATE
  decompression, account/order/position/symbol/deal record parsing, live quotes,
  bar and tick history, market depth, margin math, and signed trade requests.
- **Safety boundaries:** Explicit `live` feature gate, strict allocation and
  inflation budgets, and zeroized secret key material.
- **Browser support:** Compiles cleanly to `wasm32-unknown-unknown` with
  `wasm-bindgen` bindings.

See [`AUTH.md`](https://github.com/Jordan-Hall/broker-wire/blob/master/wire-codec/AUTH.md)
and [`STATUS.md`](https://github.com/Jordan-Hall/broker-wire/blob/master/wire-codec/STATUS.md)
for protocol state machines and wire coverage, and the workspace
[`README.md`](https://github.com/Jordan-Hall/broker-wire/blob/master/README.md)
for the full crate overview.

## License

Licensed under the [MIT License](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE).

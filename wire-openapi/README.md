# broker-wire-openapi

Zero-dependency Rust Protocol Buffers (proto3) framing codec, message envelope,
spot market-data parser, and blocking client for cTrader Open API-compatible
protobuf-over-TLS retail broker gateways.

> **Disclaimer:** Independent, unofficial, unapproved open-source library. Not
> affiliated with, endorsed by, approved by, or supported by Spotware Systems
> Ltd (`cTrader`) or any broker. All trademarks belong to their respective
> owners.

## Features

- **Zero external dependencies:** Self-contained proto3 wire encoder/decoder and
  4-byte length-prefixed framer.
- **Session & trading:** Application and account authorization messages,
  spot price subscriptions, market/limit/stop/stop-limit orders, order/position
  amendments, cancellations, partial/full closes, and execution event parsing.
- **Transport agnostic:** Works over any `std::io::Read + Write` stream (TLS in
  production, TCP for loopback integration tests).

## License

Licensed under the [MIT License](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE).

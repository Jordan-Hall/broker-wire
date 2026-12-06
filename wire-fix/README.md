# broker-wire-fix

Zero-dependency Rust FIX 4.4 and FIX 5.0 SP2 (over FIXT.1.1) protocol engine,
session state machine, stream framer, market-data codec, and order/execution
report builder.

> **Disclaimer:** Independent, unofficial, unapproved open-source library. Not
> affiliated with, endorsed by, approved by, or supported by FIX Protocol Ltd
> (`FIX`) or any broker. All trademarks belong to their respective owners.

## Features

- **Zero external dependencies:** Pure Rust standard library implementation.
- **Session layer:** Logon, Heartbeat, TestRequest, ResendRequest, and Logout
  with sequence number tracking.
- **Application layer:** Market, Limit, Stop, Stop-Limit, Cancel, and
  Cancel/Replace orders plus ExecutionReport (`35=8`) and OrderCancelReject
  (`35=9`) parsing and market-data subscriptions.
- **Transport agnostic:** Runs over any `std::io::Read + Write` stream (TCP or TLS).

## License

Licensed under the [MIT License](https://github.com/Jordan-Hall/broker-wire/blob/master/LICENSE).

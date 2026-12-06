# broker-wire-session

Blocking MT5-compatible direct TCP session client built on `broker-wire-codec`.

> **Disclaimer:** Independent, unofficial, unapproved open-source library. Not
> affiliated with, endorsed by, approved by, or supported by MetaQuotes Ltd
> (`MT5` / `MetaTrader 5`) or any broker. All trademarks belong to their
> respective owners.

`Session` owns TCP framing, authentication, directional ciphers and message
reassembly. `client::Client` maintains synchronized account state,
subscriptions, quotes and request/result correlation. `broker-wire-codec`
contains the offline codecs.

The session client connects directly to a broker over TCP. It has no
web-terminal, HTTP calculator, vendor DLL or running-terminal dependency.
Client build 6182 computes both challenge programs locally. A connection
profile supplies expected account/server identity and compatibility metadata.

## Authentication boundary

`broker_wire_codec::challenge` interprets tag-28 and tag-35 programs for client build
6182. It computes fresh answers for each response; there is no captured-answer
lookup, challenge-hash enrollment, zero fallback or remote calculation service.

Profile JSON contains `client_build`, `server_build`, `environment`, and a
required `account` object with `login`, `mode` and the exact `server` name.
Mode is `demo`, `contest` or `real`. Optional `account.read_only: true`
restricts the session to heartbeat, history and market subscriptions. Profiles
and credentials belong in ignored local storage.

The login must match before dialing. The server response must contain exactly
one matching UTF-16 server name; missing, duplicate or malformed challenge
programs and unsupported client/server builds stop synchronization. The
synchronized account must match the requested login. A later account update for
a different login invalidates the session before any further request. Read-only
broker updates immediately restrict mutations.

Certificate and OTP serializers exist in the codec; full socket flows for
certificate enrollment and passkeys remain unimplemented.

## Runtime behavior and limits

The client sends a keepalive after 10 seconds without a send, and fails after
45 seconds with nothing received (`RECEIVE_DEADLINE`) so a silent peer is
detected promptly.

Authentication runs once per connection. Account readiness requires validated
synchronization and the requested login. TCP fragments survive idle polls;
decryption precedes decompression. Malformed incoming application state
requires a new connection and full synchronization.

`Session::account()` returns the latest verified account record.
`Client::state` receives subsequent account, order, position and symbol
updates. `Client::quotes` receives live quote messages and supplies currency
conversion routes.

History returns broker-clock seconds (or milliseconds for ticks). Callers own
UTC conversion and higher-timeframe aggregation. `Client::orders` filters on
execution/cancellation time. `Client::ticks` retains duplicate timestamps and
bounds requests to 31 days and four million ticks; `TickWalk` streams day by
day using broker cache tokens. `subscribe_depth` and `take_depth_updates`
expose ordered wire deltas.

Trade submission never retries after transmission begins. Request IDs correlate
responses; they do not make broker submission idempotent. Timeouts,
disconnects and partial fills require authoritative reconciliation by the host
application.

## Local probes

Set `WIRE_ADDRESS` (comma-separated `host:port` or `[IPv6]:port` seeds),
`WIRE_LOGIN`, `WIRE_PASSWORD`, `WIRE_SERVER`, and `WIRE_LOGIN_PROFILE` in the
process environment:

```powershell
cargo run --locked -p broker-wire-session --features live --example auth_probe -j1 -- --json
```

Additional examples (`market_probe`, `history_probe`, `reconnect_probe`,
`demo_trade_probe`, `advanced_trade_probe`) and helper scripts under
`scripts/` exercise read-only and supervised demo flows.

# Codec status

The offline codec (`wire-codec`) supports wire authentication, synchronization,
quotes, subscriptions, depth, bar/tick history, order/deal records, retail
margin calculation, and signed trade requests. Networking and synchronized
account state live in `wire-session`.

The challenge module interprets arbitrary bounded tag-28 and tag-35 programs for
client build 6182; other client versions and authentication methods remain
unverified.

`trade` provides the 800-byte wire request codec and `records::TradeResult`
separates order and deal tickets. Durable execution intent and reconciliation
belong to the host application.

Bar history handles symbols with in-session gaps (empty run preceding a skip).
Unsupported inner compression flags, anchor flag 4, and unrecognized reply
statuses return explicit errors.

See [the session guide](../wire-session/README.md) for runtime behavior and limits.

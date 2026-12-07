# Security policy

## Supported versions

Security fixes go to the latest released minor version of every crate.

## Reporting a vulnerability

Please do **not** open a public issue for a security problem.

Report it privately through GitHub:
<https://github.com/Jordan-Hall/broker-wire/security/advisories/new>

Include the affected crate and version, a description, and a minimal
reproduction using synthetic data. Never send real credentials or captured
account traffic. You can expect an acknowledgement within a few days and a fix
or mitigation plan after triage.

## Scope

In scope: memory-safety or logic errors in parsing untrusted server data
(panics, unbounded allocation, decompression bombs), key or credential
handling, and incorrect trade-request construction.

Out of scope: behaviour of third-party brokers, platforms or servers, and
account or Terms of Service questions for your broker.

## Hardening already in place

- `unsafe_code` is forbidden workspace-wide.
- Strict allocation and inflation budgets in the decoders.
- Secret key material is zeroized.
- Network I/O is opt-in (`live` feature); the default build opens no sockets.

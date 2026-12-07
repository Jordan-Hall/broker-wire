# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

All six crates (`broker-wire`, `broker-wire-codec`, `broker-wire-session`,
`broker-wire-webterm`, `broker-wire-fix`, `broker-wire-openapi`) share one
version number and are released together.

## [Unreleased]

## [1.0.0](https://github.com/Jordan-Hall/broker-wire/compare/v0.1.0...v1.0.0) - 2026-12-07

### Added

- Stable `1.0.0` release of the six-crate `broker-wire` SDK (`broker-wire`,
  `broker-wire-codec`, `broker-wire-session`, `broker-wire-webterm`,
  `broker-wire-fix`, `broker-wire-openapi`).
- Complete rustdoc coverage across every public item, runnable doctests, and
  cross-linked crate-family documentation on crates.io and docs.rs.
- Workspace lint policy: `unsafe_code = "forbid"`, `missing_docs`,
  `missing_debug_implementations`, `unreachable_pub`, `rust_2018_idioms`,
  `clippy::all`, and `clippy::cargo`.
- Automated PR-driven releases and changelog generation via `release-plz`,
  plus CI gates for `cargo doc -D warnings`, `cargo-deny`, `wasm32`, MSRV 1.88,
  and `cargo-semver-checks`.
- `CONTRIBUTING.md`, `SECURITY.md`, and `CODE_OF_CONDUCT.md`.

### Changed

- [**breaking**] Made the internal `hexutil` helper crate-private in
  `broker-wire-codec` and removed the last `unsafe` block from the workspace.

### Fixed

- Updated `Cargo.lock` dependencies to resolve upstream RUSTSEC advisories and
  allowed `CDLA-Permissive-2.0` in `deny.toml` for `webpki-roots` ([#2](https://github.com/Jordan-Hall/broker-wire/pull/2)).
- Added `Debug` implementations across all `wasm32` exported structs so
  `RUSTFLAGS=-Dwarnings` passes cleanly on `wasm32-unknown-unknown` ([#2](https://github.com/Jordan-Hall/broker-wire/pull/2)).

## [0.1.0] - 2026-12-07

### Added

- Initial public release of the six `broker-wire` crates.
- `broker-wire-codec`: offline MT5-compatible binary codecs (native and `wasm32`).
- `broker-wire-session`: blocking direct TCP client.
- `broker-wire-webterm`: async WebSocket gateway client and `wasm32` codec.
- `broker-wire-fix`: zero-dependency FIX 4.4 / 5.0 SP2 engine.
- `broker-wire-openapi`: zero-dependency cTrader Open API-compatible client.
- `broker-wire`: umbrella SDK with feature flags and a `prelude`.

[Unreleased]: https://github.com/Jordan-Hall/broker-wire/compare/v1.0.0...HEAD
[0.1.0]: https://github.com/Jordan-Hall/broker-wire/releases/tag/v0.1.0

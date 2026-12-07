# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

All six crates (`broker-wire`, `broker-wire-codec`, `broker-wire-session`,
`broker-wire-webterm`, `broker-wire-fix`, `broker-wire-openapi`) share one
version number and are released together.

## [Unreleased]

## [0.2.0](https://github.com/Jordan-Hall/broker-wire/compare/v0.1.0...v0.2.0) - 2026-12-07

### Added

- [**breaking**] harden crates to Rust API standards, add full rustdoc, and enable release-plz auto-releases

### Fixed

- satisfy cargo-deny advisories/licenses and wasm32 -Dwarnings ([#2](https://github.com/Jordan-Hall/broker-wire/pull/2))

### Added
- Workspace lint policy: `unsafe_code = "forbid"`, `missing_docs`,
  `missing_debug_implementations`, `unreachable_pub`, clippy `all` and `cargo`.
- `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`.
- Crate links, badges and quick-start examples in every README.

## [0.1.0] - 2026-12-07

### Added
- Initial public release of the six `broker-wire` crates.
- `broker-wire-codec`: offline MT5-compatible binary codecs (native and `wasm32`).
- `broker-wire-session`: blocking direct TCP client.
- `broker-wire-webterm`: async WebSocket gateway client and `wasm32` codec.
- `broker-wire-fix`: zero-dependency FIX 4.4 / 5.0 SP2 engine.
- `broker-wire-openapi`: zero-dependency cTrader Open API-compatible client.
- `broker-wire`: umbrella SDK with feature flags and a `prelude`.

[Unreleased]: https://github.com/Jordan-Hall/broker-wire/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Jordan-Hall/broker-wire/releases/tag/v0.1.0

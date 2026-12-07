# Contributing to broker-wire

Thanks for helping. This is a small, security-sensitive SDK, so the bar is
simple: keep it correct, keep it tested, keep it unofficial and clean.

## Ground rules

- **Branch:** `master`. Open pull requests against it.
- **No third-party material.** Only contribute code you wrote yourself. Never
  include third-party source code, binaries, proprietary assets or real
  account data. Tests use synthetic fixtures only.
- **No secrets.** No credentials, tokens, server addresses of private
  infrastructure, or account numbers in code, tests, fixtures or issues.
- **Trademarks.** Refer to third-party platforms nominatively and only to
  describe interoperability. Keep the unaffiliated disclaimer in the READMEs.
- **No unsafe.** `unsafe_code` is forbidden workspace-wide.

## Before you open a PR

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --features broker-wire-session/live -- -D warnings
cargo test --workspace --locked --features broker-wire-session/live
cargo doc --workspace --no-deps --all-features
```

Run tests with `-j1` on small machines. The MSRV is Rust 1.88; do not use newer
language or library features.

## Style

- Follow the [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/).
- Document every public item. Add a runnable example where it helps.
- Public enums and structs that may grow are `#[non_exhaustive]`.
- Errors implement `std::error::Error`, `Debug` and `Display`; types that can
  cross threads are `Send + Sync`.
- Add a test for every bug you fix and every message you add. Fixtures are
  synthetic and checked in under `tests/`.
- Do not edit `CHANGELOG.md` or versions; release-plz generates them from your
  PR title.

## Pull requests and releases

All changes go through pull requests into `master` (direct pushes are blocked).
PRs are squash-merged and **the PR title becomes the commit message**, so it
must be a [Conventional Commit](https://www.conventionalcommits.org/):
`feat: ...`, `fix: ...`, `docs: ...`, `chore: ...`, and `feat!: ...` for a
breaking change. CI checks the title.

Releases are automated by [release-plz](https://release-plz.dev). After PRs
merge, a bot keeps one "release" PR open that bumps the shared version of all
six crates and updates `CHANGELOG.md`. Merging that PR publishes to crates.io,
tags `vX.Y.Z` and creates the GitHub release. Do not edit versions or
`CHANGELOG.md` by hand in feature PRs.

## Versioning

Semantic Versioning, one version for all six crates. Breaking changes need a
major bump after 1.0. CI runs `cargo semver-checks` against the last release.

## Licence

By contributing you agree that your work is licensed under the MIT License.

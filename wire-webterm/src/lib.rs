//! Async client and browser codec for an MT5-compatible web gateway
//! (`wss://host:443/terminal`).
//!
//! The crate speaks the binary WebSocket protocol that retail brokers expose
//! to their browser-based trading terminals: an AES-256-CBC framed command
//! stream with a two-step handshake (session authentication, then account
//! login). It is an independent implementation of that wire format, written
//! to give native and browser hosts one shared, tested codec.
//!
//! It has two halves:
//!
//! * **Native (non-`wasm32`)**: [`Client`] owns one authenticated socket and
//!   exposes account, symbol, quote, position, order, deal and candle reads
//!   plus raw trade submission. [`Session`] sits on top of it and adds
//!   reconnection with back-off, UTC time conversion, equity and tick-value
//!   derivation and duplicate-safe trade submission. [`find_web_terminal`]
//!   and friends resolve a broker server name to a gateway host through a
//!   caller-supplied directory service.
//! * **Everywhere (including `wasm32`)**: [`protocol`], [`crypto`], [`parse`]
//!   and [`wire_session::WireSession`] are transport-independent: they build
//!   and decode frames but never open a socket, so a browser can keep its own
//!   `WebSocket`. On `wasm32` the crate also exports `wasm-bindgen` wrappers
//!   (for example `WebTermSession` and `WebTermLiveBook`) that expose the
//!   `browser_*` decoders to JavaScript as JSON.
//!
//! # Modules
//!
//! * [`client`] (native only): the low-level connected [`Client`].
//! * [`session`] (native only): the long-running [`Session`] and its trade
//!   request, receipt and snapshot types.
//! * [`search`] (native only): broker directory lookup and endpoint choice.
//! * [`protocol`]: command ids, record sizes and builders for outgoing frames.
//! * [`parse`]: decoders for account, symbol, quote, position, order, deal and
//!   candle records.
//! * [`crypto`]: the AES-256-CBC frame cipher.
//! * [`wire_session`]: a sans-IO handshake and framing state machine.
//! * [`browser_book`], [`browser_live_book`], [`browser_updates`],
//!   [`browser_catalog`], [`browser_quotes`], [`browser_specs`],
//!   [`browser_history`], [`browser_reads`]: strict, size-bounded decoders that
//!   turn raw frames into versioned JSON documents for browser hosts.
//!
//! # Example
//!
//! Connecting needs a directory service to resolve the server name; set
//! `WIRE_DIRECTORY_URL` and `WIRE_DIRECTORY_CODE` (see [`DirectoryConfig`]),
//! or use [`Client::connect_with_directory`].
//!
//! ```no_run
//! use broker_wire_webterm::{Client, Error};
//!
//! # async fn run() -> Result<(), Error> {
//! let client = Client::connect(12345678, "account-password", "Example-Demo").await?;
//! let account = client.account().await?;
//! println!("{} {}", account.balance, account.currency);
//! # Ok(())
//! # }
//! ```
//!
//! # Security notes
//!
//! * The gateway's TLS certificate is **not** verified (see the private `tls`
//!   module): gateway hosts are often addressed by IP or accelerator name, so
//!   hostname checks cannot succeed. Treat the network path accordingly and
//!   use demo credentials when testing.
//! * Types that hold a password or session key implement `Debug` without
//!   printing them, and key material is zeroized where this crate owns it.
//!
//! ## The broker-wire crate family
//!
//! * [`broker-wire`](https://docs.rs/broker-wire): the umbrella crate; one
//!   MIT-licensed SDK over the family's wire protocols, with each crate behind
//!   a feature flag.
//! * [`broker-wire-codec`](https://docs.rs/broker-wire-codec): offline
//!   MT5-compatible binary wire-protocol codecs (native and `wasm32`).
//! * [`broker-wire-session`](https://docs.rs/broker-wire-session): a blocking
//!   TCP broker session client built on the codec crate.
//! * [`broker-wire-webterm`](https://docs.rs/broker-wire-webterm): this crate,
//!   the async MT5-compatible WebSocket gateway client and browser codec.
//! * [`broker-wire-fix`](https://docs.rs/broker-wire-fix): a zero-dependency
//!   FIX 4.4 / 5.0 SP2 / FIXT.1.1 protocol engine.
//! * [`broker-wire-openapi`](https://docs.rs/broker-wire-openapi): a
//!   zero-dependency cTrader Open API-compatible protobuf/TLS client and
//!   framing codec.
//!
//! Source and issue tracker: <https://github.com/Jordan-Hall/broker-wire>.

pub mod browser_book;
pub mod browser_catalog;
#[cfg(target_arch = "wasm32")]
#[allow(unreachable_pub)]
mod browser_codec;
pub mod browser_history;
pub mod browser_live_book;
pub mod browser_quotes;
pub mod browser_reads;
pub mod browser_specs;
pub mod browser_updates;
#[cfg(not(target_arch = "wasm32"))]
pub mod client;
pub mod crypto;
pub mod parse;
pub mod protocol;
#[cfg(not(target_arch = "wasm32"))]
pub mod search;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;
#[cfg(not(target_arch = "wasm32"))]
mod tls;
pub mod wire_session;

#[cfg(not(target_arch = "wasm32"))]
pub use client::{Client, Error};
pub use parse::{Account, Candle, Deal, Order, Position, Quote, Symbol};
#[cfg(not(target_arch = "wasm32"))]
pub use search::{DirectoryConfig, find_web_terminal, find_web_terminal_with, pick_web_terminal};
#[cfg(not(target_arch = "wasm32"))]
pub use session::{Command, OrderKind, Receipt, Session, SessionError, Side, Snapshot};

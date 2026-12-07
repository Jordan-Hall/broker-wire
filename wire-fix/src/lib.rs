//! Zero-dependency FIX protocol engine targeting FIX 5.0 SP2 over FIXT.1.1,
//! with FIX.4.4 fallback for brokers that run it.
//!
//! Pure Rust with no external dependencies, sharing the common order command
//! model with the other transports. Covers the full order set: market,
//! buy/sell limit, buy/sell stop, stop-limit, cancel, cancel/replace, and
//! execution-report parsing. The session layer handles logon, heartbeat,
//! test-request, resend and logout messages with sequence numbers.
//!
//! The engine builds and consumes messages; nothing connects until the caller
//! does. The blocking helpers in [`connector`] and [`client`] run over any
//! `std::io::Read + Write` stream, so TLS can be supplied by the caller.
//!
//! # Modules
//!
//! - [`message`]: [`Message`] tag/value encoding, decoding and checksum
//!   verification.
//! - [`session`]: [`Session`] sequence numbers and administrative messages for a
//!   [`FixVersion`].
//! - [`order`]: [`NewOrder`], [`cancel`], [`cancel_replace`] and
//!   [`ExecReport`] parsing.
//! - [`marketdata`]: market-data requests and bid/ask extraction.
//! - [`connector`]: [`FixFramer`] stream framing and a blocking connection.
//! - [`client`]: [`FixClient`], which drives a connection with a session.
//!
//! # Example
//!
//! Build a logon, check it, and read it back through the stream framer. No
//! I/O is involved.
//!
//! ```
//! use broker_wire_fix::{FixFramer, FixVersion, Message, Session};
//!
//! let mut session = Session::new(FixVersion::Fix44, "SENDER", "TARGET", 30);
//! let raw = session.logon(None, None);
//! assert!(Message::verify_checksum(&raw));
//!
//! let mut framer = FixFramer::new();
//! framer.push(&raw);
//! let logon = framer.next_message().expect("one complete message");
//! assert_eq!(logon.msg_type(), Some("A"));
//! assert_eq!(logon.get(8), Some("FIX.4.4"));
//! assert_eq!(logon.get(49), Some("SENDER"));
//! ```
//!
//! ## The broker-wire crate family
//!
//! The crates are published from one repository, <https://github.com/Jordan-Hall/broker-wire>:
//!
//! - [`broker-wire`](https://docs.rs/broker-wire): the umbrella crate re-exporting the others behind Cargo features.
//! - [`broker-wire-codec`](https://docs.rs/broker-wire-codec): offline binary wire-protocol codecs: framing, handshake, compression, quotes, bars, ticks, depth, margin and signed trade records.
//! - [`broker-wire-session`](https://docs.rs/broker-wire-session): blocking TCP broker session client built on the codec (network use needs the `live` feature).
//! - [`broker-wire-webterm`](https://docs.rs/broker-wire-webterm): async WebSocket web-gateway client and `wasm32` browser codec.
//! - [`broker-wire-fix`](https://docs.rs/broker-wire-fix) **(this crate)**: zero-dependency FIX 4.4 / 5.0 SP2 / FIXT.1.1 protocol engine.
//! - [`broker-wire-openapi`](https://docs.rs/broker-wire-openapi): zero-dependency Protobuf Open API framing codec and blocking client.

pub mod client;
pub mod connector;
pub mod marketdata;
pub mod message;
pub mod order;
pub mod session;

pub use client::FixClient;
pub use connector::FixFramer;
pub use connector::TcpFixConn;
pub use message::Message;
pub use order::{ExecReport, NewOrder, OrdType, Side, Tif, cancel, cancel_replace};
pub use session::{FixVersion, Session};

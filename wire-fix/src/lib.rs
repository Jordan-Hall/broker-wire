//! Zero-dependency FIX protocol engine targeting FIX 5.0 SP2 over FIXT.1.1,
//! with FIX.4.4 fallback for brokers that run it.
//!
//! Cross-platform (pure Rust, no_std-friendly core), sharing the common order
//! command model with the other transports. Covers the full order set: market,
//! buy/sell limit, buy/sell stop, stop-limit, cancel, cancel/replace, and
//! execution-report parsing. Session layer handles logon/heartbeat/test-request/
//! resend/logout with sequence numbers.
//!
//! No live connection is wired here; it builds and consumes messages so it can
//! run over any TCP/TLS transport and be driven against a broker's FIX endpoint
//! once credentials/tier are confirmed.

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

//! Open API protobuf-over-TLS broker transport in pure Rust.
//!
//! Covers the `ProtoMessage` envelope and 4-byte length-prefix framing,
//! application/account authorization, spot market data, and the full order
//! set: market/limit/stop/stop-limit new orders, order/position amendments,
//! cancellations, partial/full closes, and execution event parsing.
//!
//! No live connection or credentials are embedded here; it runs over any
//! `std::io::Read + Write` stream (TLS in production, TCP in tests) once the
//! caller supplies OAuth credentials and an account identifier.

pub mod client;
pub mod marketdata;
pub mod message;
pub mod order;
pub mod protobuf;

pub use client::{Conn, OpenApiClient};
pub use message::{Framer, ProtoMessage};
pub use order::{ExecutionEvent, NewOrder};

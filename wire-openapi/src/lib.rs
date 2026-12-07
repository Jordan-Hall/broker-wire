//! Open API protobuf-over-TLS broker transport in pure Rust.
//!
//! Covers the `ProtoMessage` envelope and 4-byte length-prefix framing,
//! application/account authorization, spot market data, and the full order
//! set: market/limit/stop/stop-limit new orders, order/position amendments,
//! cancellations, partial/full closes, and execution event parsing.
//!
//! No live connection or credentials are embedded here; it runs over any
//! `std::io::Read + Write` stream (TLS in production, TCP in tests) once the
//! caller supplies OAuth credentials and an account identifier. The crate has
//! no dependencies, so TLS is supplied by the caller and handed to
//! [`Conn::from_stream`].
//!
//! # Modules
//!
//! - [`message`]: the [`ProtoMessage`] envelope, the incremental [`Framer`] and
//!   payload-type constants.
//! - [`protobuf`]: the minimal proto3 writer and parser used by every message.
//! - [`order`]: authentication and order request builders, and
//!   [`ExecutionEvent`] parsing.
//! - [`marketdata`]: spot subscription requests and [`marketdata::SpotEvent`]
//!   parsing.
//! - [`client`]: [`Conn`] (blocking framed connection) and [`OpenApiClient`]
//!   (authentication, subscription and order helpers).
//!
//! # Example
//!
//! Build a request, frame it, and read it back with the incremental
//! [`Framer`]. No I/O is involved.
//!
//! ```
//! use broker_wire_openapi::message::APPLICATION_AUTH_REQ;
//! use broker_wire_openapi::{Framer, ProtoMessage};
//!
//! let message = ProtoMessage::new(APPLICATION_AUTH_REQ, vec![0x0a, 0x01, b'x']).with_id("req-1");
//! let framed = message.encode_framed();
//!
//! let mut framer = Framer::new();
//! framer.push(&framed[..3]); // a partial read yields nothing yet
//! assert!(framer.next().is_none());
//! framer.push(&framed[3..]);
//! assert_eq!(framer.next(), Some(message));
//! ```
//!
//! The request builders return ready-made envelopes:
//!
//! ```
//! use broker_wire_openapi::marketdata::{SUBSCRIBE_SPOTS_REQ, subscribe_spots};
//!
//! let request = subscribe_spots(42, &[1, 2, 3]);
//! assert_eq!(request.payload_type, SUBSCRIBE_SPOTS_REQ);
//! assert_eq!(&request.encode_framed()[..4], &(request.encode().len() as u32).to_be_bytes());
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
//! - [`broker-wire-fix`](https://docs.rs/broker-wire-fix): zero-dependency FIX 4.4 / 5.0 SP2 / FIXT.1.1 protocol engine.
//! - [`broker-wire-openapi`](https://docs.rs/broker-wire-openapi) **(this crate)**: zero-dependency Protobuf Open API framing codec and blocking client.

pub mod client;
pub mod marketdata;
pub mod message;
pub mod order;
pub mod protobuf;

pub use client::{Conn, OpenApiClient};
pub use message::{Framer, ProtoMessage};
pub use order::{ExecutionEvent, NewOrder};

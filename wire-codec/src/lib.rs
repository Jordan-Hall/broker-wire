//! Offline byte codecs for an MT5-compatible direct broker wire protocol.
//!
//! This crate turns bytes into typed values and back again. It performs no
//! I/O, opens no sockets and keeps no clocks: authentication, framing,
//! compression, market data, account records and trade encoding are all pure
//! functions or small state machines over byte slices. The companion
//! `broker-wire-session` crate owns the sockets and drives these codecs.
//!
//! All multi-byte integers on the wire are little-endian unless a module says
//! otherwise. Malformed input is rejected with a [`ProtocolError`]; decoders
//! never panic on wire data and never guess at truncated or inconsistent
//! records.
//!
//! The crate is inert by default: network use is gated behind the `live`
//! feature (see [`LIVE_ENABLED`] and [`ensure_live_allowed`]).
//!
//! # Quick start
//!
//! Frames are the outermost layer: a 9-byte header followed by the payload.
//! [`FrameParser`] reassembles frames from arbitrary read boundaries.
//!
//! ```
//! use broker_wire_codec::{FINAL, Frame, FrameParser};
//!
//! let frame = Frame::new(10, 1, FINAL, b"abc".to_vec());
//! let wire = frame.pack();
//!
//! let mut parser = FrameParser::default();
//! let frames = parser.feed(&wire)?;
//! assert_eq!(frames, vec![frame]);
//! parser.finish()?;
//! # Ok::<(), broker_wire_codec::ProtocolError>(())
//! ```
//!
//! # Modules
//!
//! Framing and transport encoding:
//!
//! * [`frame`]: the 9-byte frame header, flags and incremental frame parser.
//! * [`reassembly`]: joins fragmented frames into whole messages.
//! * [`compression`]: LZO1X payload envelope and inner DEFLATE columns.
//! * [`cipher`]: the handshake and session stream ciphers.
//! * [`tlv`]: tag/length/value lists used in authentication and trade payloads.
//! * [`bitpack`]: the bit-level packed-integer codec used by quote and depth records.
//!
//! Authentication and session setup:
//!
//! * [`auth`]: hello and authentication request builders and reply parsers.
//! * [`challenge`]: interpreters for the server challenge programs (tags 28 and 35).
//! * [`crypto`]: password hash, challenge response and device identifier.
//! * [`keys`]: session-key and trade-key derivation.
//! * [`login`]: login values and the command-12 synchronization request.
//! * [`metadata`]: the application identity text sent in tag 127.
//! * [`profile`]: connection metadata and expected account identity.
//! * [`handshake`]: an offline state machine tying the steps above together.
//! * [`md5`]: MD5 with a caller-supplied initial state.
//! * [`sync`]: the synchronization-stream reader.
//! * [`read_session`]: a browser-oriented, opaque session wrapper.
//!
//! Records and market data:
//!
//! * [`records`]: fixed broker records (symbols, orders, deals).
//! * [`account`]: the fixed-size account record and balance updates.
//! * [`updates`]: broker-pushed account, order and position changes.
//! * [`quotes`]: live-tick and market-watch quote records.
//! * [`depth`]: market-depth records.
//! * [`bars`]: M1 bar history containers.
//! * [`history`]: quote-history column groups and trailing-hour segments.
//! * [`tick_history`]: tick-history responses.
//! * [`trade_history`]: order and deal history.
//! * [`margin`]: retail margin calculation.
//!
//! Requests and trading:
//!
//! * [`requests`]: history and password-change request bodies.
//! * [`subscription`]: quote, depth and dated bar-history requests.
//! * [`trade`]: the 800-byte trade request record and its signed payload.
//! * [`error`]: the shared [`ProtocolError`] type.
//!
//! JSON projections for browser hosts:
//!
//! * [`browser_history`]: bounded M1 history as JSON.
//! * [`browser_quotes`]: sparse quote observations as JSON.
//! * [`browser_trade`]: JSON trade commands to trade request records.
//! * [`read_live_book`]: an owned observed book kept apart from the synchronization baseline.
//! * [`read_quote_prices`]: catalog-scaled quote observations.
//!
//! On `wasm32` targets an additional private module exposes the browser entry
//! points through `wasm-bindgen`.
//!
//! ## The broker-wire crate family
//!
//! * [`broker-wire`](https://docs.rs/broker-wire): the unified SDK covering the binary TCP, WebSocket, FIX and Open API protocols.
//! * [`broker-wire-codec`](https://docs.rs/broker-wire-codec): this crate, the offline byte codecs.
//! * [`broker-wire-session`](https://docs.rs/broker-wire-session): a blocking TCP broker session client built on this crate.
//! * [`broker-wire-webterm`](https://docs.rs/broker-wire-webterm): an async MT5-compatible WebSocket gateway client and browser (`wasm32`) codec.
//! * [`broker-wire-fix`](https://docs.rs/broker-wire-fix): a dependency-free FIX 4.4 / 5.0 SP2 / FIXT.1.1 protocol engine.
//! * [`broker-wire-openapi`](https://docs.rs/broker-wire-openapi): a dependency-free cTrader Open API-compatible protobuf/TLS client and framing codec.
//!
//! Source and issue tracker: <https://github.com/Jordan-Hall/broker-wire>.

pub mod error;
pub(crate) mod hexutil;

pub mod account;
pub mod auth;
pub mod bars;
pub mod bitpack;
#[cfg(target_arch = "wasm32")]
#[allow(unreachable_pub)]
mod browser_codec;
pub mod browser_history;
pub mod browser_quotes;
pub mod browser_trade;
pub mod challenge;
pub mod cipher;
pub mod compression;
pub mod crypto;
pub mod depth;
pub mod frame;
pub mod handshake;
pub mod history;
pub mod keys;
pub mod login;
pub mod margin;
pub mod md5;
pub mod metadata;
pub mod profile;
pub mod quotes;
pub mod read_live_book;
pub mod read_quote_prices;
pub mod read_session;
mod read_snapshot;
mod reader;
pub mod reassembly;
pub mod records;
pub mod requests;
pub mod subscription;
pub mod sync;
pub mod tick_history;
pub mod tlv;
pub mod trade;
pub mod trade_history;
pub mod updates;

pub use cipher::{SessionCipher, startup_decrypt_default, startup_encrypt_default};
pub use error::{ProtocolError, Result};
pub use frame::{COMPRESSED, FINAL, Frame, FrameParser};
pub use profile::LoginProfile;

/// Whether the build explicitly enables network use.
pub const LIVE_ENABLED: bool = cfg!(feature = "live");

/// Tripwire that ANY future live/connect/send path MUST call first. It hard-fails
/// unless the crate was deliberately built with the `live` feature, so this crate
/// cannot be used to trade by accident.
///
/// # Panics
///
/// Panics with `"wire-codec networking requires the live feature"` when the
/// `live` feature is not enabled ([`LIVE_ENABLED`] is `false`).
pub fn ensure_live_allowed() {
    // The constant-valued assertion is the point: this is a compile-time policy
    // tripwire, not a runtime check.
    #[allow(clippy::assertions_on_constants)]
    {
        assert!(
            LIVE_ENABLED,
            "wire-codec networking requires the live feature"
        );
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;

    // The default build must be inert, and these two say so. They are scoped to
    // the default build because that is the claim: "disabled unless someone
    // deliberately asks" cannot be tested in a build where someone has.
    #[cfg(not(feature = "live"))]
    mod without_live {
        use super::*;

        #[test]
        #[allow(clippy::assertions_on_constants)]
        fn live_is_disabled_by_default() {
            assert!(!LIVE_ENABLED, "wire-codec must ship disabled");
        }

        #[test]
        #[should_panic(expected = "requires the live feature")]
        fn guard_refuses_when_disabled() {
            ensure_live_allowed();
        }
    }

    // The mirror image. Opting in has to actually work, or the tripwire is not
    // a gate but a wall, and the only way past a wall is to remove it.
    #[cfg(feature = "live")]
    mod with_live {
        use super::*;

        #[test]
        #[allow(clippy::assertions_on_constants)]
        fn live_is_enabled_only_when_asked_for() {
            assert!(LIVE_ENABLED, "the live feature must set the flag it names");
        }

        #[test]
        fn guard_permits_when_explicitly_enabled() {
            ensure_live_allowed();
        }
    }
}

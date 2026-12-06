//! # `broker-wire` — Multi-Broker Wire Protocol SDK
//!
//! A modular, MIT-licensed Rust SDK unifying standalone broker protocol crates
//! behind clean Cargo feature flags:
//!
//! - [`codec`] (`feature = "codec"`, default): Offline binary wire-protocol
//!   codecs for framing, handshake authentication, LZO1X/DEFLATE compression,
//!   quotes, bars, ticks, depth, margin math, and signed trade records (native
//!   + `wasm32`).
//! - [`fix`] (`feature = "fix"`, default): Zero-dependency FIX 4.4 / 5.0 SP2 /
//!   FIXT.1.1 protocol engine, session layer, stream framer, market data, and
//!   order/execution reports.
//! - [`openapi`] (`feature = "openapi"`, default): Zero-dependency Protobuf
//!   (proto3) Open API framing codec, spot market data, and blocking client.
//! - [`session`] (`feature = "session"` / `"session-live"`): Blocking direct
//!   TCP broker session client built on `broker-wire-codec`.
//! - [`webterm`] (`feature = "webterm"`): Async WebSocket web-gateway client
//!   and `wasm32` browser codec.
//!
//! ## Quick Start
//!
//! ```rust
//! use broker_wire::ProtocolKind;
//!
//! let available = broker_wire::enabled_protocols();
//! assert!(!available.is_empty());
//! assert!(available.contains(&ProtocolKind::BinaryCodec));
//! ```

#[cfg(feature = "codec")]
pub use broker_wire_codec as codec;

#[cfg(feature = "fix")]
pub use broker_wire_fix as fix;

#[cfg(feature = "openapi")]
pub use broker_wire_openapi as openapi;

#[cfg(feature = "session")]
pub use broker_wire_session as session;

#[cfg(feature = "webterm")]
pub use broker_wire_webterm as webterm;

/// Broker protocol backends compiled into this SDK build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProtocolKind {
    /// Offline binary wire-protocol codecs (`broker-wire-codec`).
    BinaryCodec,
    /// Direct blocking TCP session client (`broker-wire-session`).
    DirectTcp,
    /// Async WebSocket web-gateway client (`broker-wire-webterm`).
    WebGateway,
    /// FIX 4.4 / 5.0 SP2 / FIXT.1.1 engine (`broker-wire-fix`).
    Fix,
    /// Protobuf/TLS Open API client (`broker-wire-openapi`).
    OpenApi,
}

impl ProtocolKind {
    /// Short stable identifier for configuration and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BinaryCodec => "binary-codec",
            Self::DirectTcp => "direct-tcp",
            Self::WebGateway => "web-gateway",
            Self::Fix => "fix",
            Self::OpenApi => "open-api",
        }
    }
}

impl std::fmt::Display for ProtocolKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Returns the list of broker protocol crates enabled via Cargo features.
#[must_use]
pub fn enabled_protocols() -> Vec<ProtocolKind> {
    let mut kinds = Vec::with_capacity(5);
    #[cfg(feature = "codec")]
    kinds.push(ProtocolKind::BinaryCodec);
    #[cfg(feature = "session")]
    kinds.push(ProtocolKind::DirectTcp);
    #[cfg(feature = "webterm")]
    kinds.push(ProtocolKind::WebGateway);
    #[cfg(feature = "fix")]
    kinds.push(ProtocolKind::Fix);
    #[cfg(feature = "openapi")]
    kinds.push(ProtocolKind::OpenApi);
    kinds
}

/// Common SDK re-exports for convenient glob imports (`use broker_wire::prelude::*;`).
pub mod prelude {
    pub use crate::{ProtocolKind, enabled_protocols};

    #[cfg(feature = "codec")]
    pub use broker_wire_codec::{Frame, FrameParser, LoginProfile, ProtocolError};

    #[cfg(feature = "fix")]
    pub use broker_wire_fix::{FixClient, FixFramer, FixVersion, Message as FixMessage};

    #[cfg(feature = "openapi")]
    pub use broker_wire_openapi::{Conn as OpenApiConn, OpenApiClient, ProtoMessage};

    #[cfg(feature = "session-live")]
    pub use broker_wire_session::Session as DirectTcpSession;

    #[cfg(all(feature = "webterm", not(target_arch = "wasm32")))]
    pub use broker_wire_webterm::{
        Client as WebTermClient, DirectoryConfig, Session as WebTermSession,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_features_expose_zero_io_broker_protocols() {
        let kinds = enabled_protocols();
        #[cfg(feature = "codec")]
        assert!(kinds.contains(&ProtocolKind::BinaryCodec));
        #[cfg(feature = "fix")]
        assert!(kinds.contains(&ProtocolKind::Fix));
        #[cfg(feature = "openapi")]
        assert!(kinds.contains(&ProtocolKind::OpenApi));
        assert_eq!(ProtocolKind::Fix.to_string(), "fix");
        assert_eq!(ProtocolKind::OpenApi.to_string(), "open-api");
    }
}

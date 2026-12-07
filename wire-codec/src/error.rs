//! Shared error type for the wire codec.
//!
//! A rejected decode is a recoverable [`ProtocolError`] carrying a
//! human-readable message, never a panic. Malformed input from the wire is
//! refused, not guessed at.

use core::fmt;

/// A malformed, truncated or unsupported wire message, or an invalid argument
/// to an encoder.
///
/// The wrapped string is a human-readable description intended for logs and
/// error messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolError(pub String);

impl ProtocolError {
    /// Create an error from any string-like message.
    pub fn new(msg: impl Into<String>) -> Self {
        ProtocolError(msg.into())
    }
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProtocolError {}

/// Result alias used throughout the codec, with [`ProtocolError`] as the error.
pub type Result<T> = core::result::Result<T, ProtocolError>;

/// Build a [`ProtocolError`] from a format string, like `format!`.
///
/// ```
/// let error = broker_wire_codec::wire_err!("bad length {}", 7);
/// assert_eq!(error.to_string(), "bad length 7");
/// ```
#[macro_export]
macro_rules! wire_err {
    ($($arg:tt)*) => { $crate::error::ProtocolError::new(format!($($arg)*)) };
}

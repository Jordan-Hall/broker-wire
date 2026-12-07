//! Strict browser read DTOs for [`CMD_ACCOUNT`](crate::protocol::CMD_ACCOUNT) account frames.
//!
//! Observed data does not establish execution authority.
use serde::Serialize;

/// Decoded [`CMD_ACCOUNT`](crate::protocol::CMD_ACCOUNT) snapshot with caller-supplied session context.
#[derive(Debug, Serialize)]
pub struct AccountRead {
    /// Schema version of the serialized JSON document (currently `1`).
    pub schema_version: u8,
    /// Caller-supplied canonical decimal account login number.
    pub login: String,
    /// Caller-supplied configured server name.
    pub configured_server: String,
    /// Non-empty server name reported inside the gateway account frame.
    pub observed_server: String,
    /// Account balance.
    pub balance: f64,
    /// Raw equity reported by the gateway frame (preserved as-is, including `0.0`).
    pub reported_equity: f64,
    /// Non-empty account deposit currency code.
    pub currency: String,
    /// Account leverage denominator (for example `100` for 1:100).
    pub leverage: u16,
    /// Server-clock offset from UTC in seconds (within `-50_400..=50_400`).
    pub timezone_shift_seconds: i32,
    /// Raw daylight-saving mode byte reported by the server.
    pub daylight_mode: u8,
    /// Freshness marker (`"not-established"`).
    pub freshness: &'static str,
    /// Book-completeness marker (`"unknown"`).
    pub book_completeness: &'static str,
}

pub(crate) fn fixed_text(bytes: &[u8]) -> Result<String, String> {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .take_while(|&unit| unit != 0)
        .collect();
    let text = String::from_utf16(&units).map_err(|_| "Invalid account text")?;
    if text.chars().any(char::is_control) {
        return Err("Invalid account text".into());
    }
    Ok(text)
}

/// Decodes a [`CMD_ACCOUNT`](crate::protocol::CMD_ACCOUNT) response body together with the caller's `login` and `configured_server`.
///
/// # Errors
///
/// Returns an error if `body` is shorter than 744 bytes or larger than 1 MiB,
/// if `login` is not a canonical positive `u64` decimal string, if
/// `configured_server` is empty, longer than 256 bytes, or contains control
/// characters, if `balance` or `reported_equity` is non-finite, if `currency`
/// or `observed_server` is empty or contains invalid UTF-16 or control
/// characters, or if `timezone_shift_seconds` falls outside `-50_400..=50_400`.
pub fn account_read(
    body: &[u8],
    login: &str,
    configured_server: &str,
) -> Result<AccountRead, String> {
    // Through the account timezone/daylight fields in the observed layout.
    if body.len() < 744 || body.len() > 1_048_576 {
        return Err("Invalid account frame length".into());
    }
    let number = login.parse::<u64>().map_err(|_| "Invalid account login")?;
    if number == 0 || number.to_string() != login {
        return Err("Invalid account login".into());
    }
    if configured_server.is_empty()
        || configured_server.len() > 256
        || configured_server.chars().any(char::is_control)
    {
        return Err("Invalid configured server".into());
    }
    let balance = f64::from_le_bytes(body[9..17].try_into().unwrap());
    let reported_equity = f64::from_le_bytes(body[17..25].try_into().unwrap());
    if !balance.is_finite() || !reported_equity.is_finite() {
        return Err("Invalid account amounts".into());
    }
    let currency = fixed_text(&body[25..89])?;
    let observed_server = fixed_text(&body[355..483])?;
    let timezone_shift_seconds = i32::from_le_bytes(body[739..743].try_into().unwrap());
    if currency.is_empty()
        || observed_server.is_empty()
        || !(-50_400..=50_400).contains(&timezone_shift_seconds)
    {
        return Err("Incomplete account identity or timezone".into());
    }
    Ok(AccountRead {
        schema_version: 1,
        login: login.into(),
        configured_server: configured_server.into(),
        observed_server,
        balance,
        reported_equity,
        currency,
        leverage: u16::from_le_bytes(body[353..355].try_into().unwrap()),
        timezone_shift_seconds,
        daylight_mode: body[743],
        freshness: "not-established",
        book_completeness: "unknown",
    })
}

/// Decodes a [`CMD_ACCOUNT`](crate::protocol::CMD_ACCOUNT) frame with [`account_read`] and serializes it as compact JSON.
///
/// # Errors
///
/// Returns an error if [`account_read`] rejects the input or if JSON serialization fails.
pub fn account_read_json(body: &[u8], login: &str, server: &str) -> Result<String, String> {
    serde_json::to_string(&account_read(body, login, server)?)
        .map_err(|_| "Account read encoding failed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame() -> Vec<u8> {
        let mut body = vec![0; 744];
        body[9..17].copy_from_slice(&123.5f64.to_le_bytes());
        body[17..25].copy_from_slice(&0f64.to_le_bytes());
        for (offset, text) in [(25, "USD"), (355, "Observed-Demo")] {
            for (index, unit) in text.encode_utf16().enumerate() {
                body[offset + index * 2..offset + index * 2 + 2]
                    .copy_from_slice(&unit.to_le_bytes());
            }
        }
        body[739..743].copy_from_slice(&10_800i32.to_le_bytes());
        body
    }
    #[test]
    fn exact_identity_and_observed_zero_equity_are_preserved() {
        let result = account_read(&frame(), "18446744073709551615", "Configured-Demo").unwrap();
        assert_eq!(result.login, "18446744073709551615");
        assert_eq!((result.balance, result.reported_equity), (123.5, 0.));
        assert_eq!(
            (
                result.configured_server.as_str(),
                result.observed_server.as_str()
            ),
            ("Configured-Demo", "Observed-Demo")
        );
        let json: serde_json::Value =
            serde_json::from_str(&account_read_json(&frame(), "42", "Demo").unwrap()).unwrap();
        assert_eq!(json["freshness"], "not-established");
        assert_eq!(json["book_completeness"], "unknown");
    }
    #[test]
    fn incomplete_and_nonfinite_frames_are_refused() {
        let body = frame();
        for length in [0, 25, 355, 739, 743] {
            assert!(account_read(&body[..length], "42", "Demo").is_err());
        }
        for amount in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut body = frame();
            body[17..25].copy_from_slice(&amount.to_le_bytes());
            assert!(account_read_json(&body, "42", "Demo").is_err());
        }
        for login in ["0", "042", "+42", "18446744073709551616"] {
            assert!(account_read(&frame(), login, "Demo").is_err());
        }
    }
    #[test]
    fn invalid_identity_text_and_timezone_are_refused() {
        let mut body = frame();
        body[25..27].copy_from_slice(&0xd800u16.to_le_bytes());
        assert!(account_read(&body, "42", "Demo").is_err());
        let mut body = frame();
        body[355..483].fill(0);
        assert!(account_read(&body, "42", "Demo").is_err());
        let mut body = frame();
        body[739..743].copy_from_slice(&50_401i32.to_le_bytes());
        assert!(account_read(&body, "42", "Demo").is_err());
    }
}

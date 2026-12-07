//! Transport-independent authentication and encrypted read commands.
//!
//! [`WireSession`] is a sans-IO state machine for the web gateway handshake:
//! it never opens a socket. The host sends the bytes it returns and feeds the
//! gateway's replies back in, so the same code serves native and browser
//! (`wasm32`) hosts. The sequence is
//! [`auth_request`](WireSession::auth_request),
//! [`accept_auth`](WireSession::accept_auth),
//! [`login_request`](WireSession::login_request),
//! [`accept_login`](WireSession::accept_login); after that
//! [`encode_read`](WireSession::encode_read), [`encode_trade`](WireSession::encode_trade)
//! and [`decode`](WireSession::decode) use the negotiated session key.
//!
//! Any failed step leaves the session closed, so a refused or corrupt
//! handshake cannot be retried on the same value.

use crate::crypto::{STATIC_KEY, aes_decrypt, aes_encrypt};
use crate::protocol::*;
use std::fmt;
use zeroize::Zeroizing;

const MAX_FRAME: usize = 16 * 1024 * 1024;

enum Phase {
    Fresh,
    AwaitAuth,
    Authenticated(Zeroizing<[u8; 32]>),
    AwaitLogin(Zeroizing<[u8; 32]>),
    Ready(Zeroizing<[u8; 32]>),
    Closed,
}

/// Sans-IO handshake and framing state machine for one gateway connection.
///
/// Create it with [`Default`], then drive it through the handshake methods in
/// order. The session key is held in zeroizing memory and never printed by
/// the [`Debug`](std::fmt::Debug) implementation.
pub struct WireSession {
    phase: Phase,
}

impl Default for WireSession {
    fn default() -> Self {
        Self {
            phase: Phase::Fresh,
        }
    }
}

/// Decodes one binary gateway message with the given AES key.
///
/// Skips the 8-byte wire header, decrypts the remainder and splits the
/// plaintext into a [`Frame`]. The decrypted bytes are zeroized on return.
///
/// # Errors
///
/// Returns a message if `raw` is larger than 16 MiB, has no ciphertext after
/// the header, fails to decrypt, or does not contain a valid response header.
pub fn decode_wire(raw: &[u8], key: &[u8]) -> Result<Frame, String> {
    if raw.len() > MAX_FRAME {
        return Err("binary response exceeds maximum size".into());
    }
    let encrypted = raw
        .get(8..)
        .filter(|bytes| !bytes.is_empty())
        .ok_or("short binary response")?;
    let plaintext = Zeroizing::new(aes_decrypt(key, encrypted)?);
    parse_response(&plaintext).ok_or_else(|| "malformed response header".into())
}

/// Decodes a handshake reply and checks it is the expected, successful one.
///
/// # Errors
///
/// Returns a message on any [`decode_wire`] failure, if the reply's command id
/// is not `command`, or if its result code is non-zero. The error text never
/// includes the response body.
pub fn handshake_frame(raw: &[u8], key: &[u8], command: u16) -> Result<Frame, String> {
    let frame = decode_wire(raw, key)?;
    if frame.cmd_id != command {
        return Err(format!(
            "unexpected command {}, expected {command}",
            frame.cmd_id
        ));
    }
    if frame.res_code != 0 {
        return Err(format!("response code {}", frame.res_code));
    }
    Ok(frame)
}

fn encrypted_command(key: &[u8], command: u16, body: &[u8]) -> Result<Vec<u8>, String> {
    if body.len() > MAX_FRAME - 32 {
        return Err("command exceeds maximum size".into());
    }
    let plaintext = Zeroizing::new(build_command(command, body));
    Ok(pack_wire(&aes_encrypt(key, &plaintext)?))
}

impl fmt::Debug for WireSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireSession").finish_non_exhaustive()
    }
}

impl WireSession {
    /// Closes the session and drops the session key.
    ///
    /// Every later call except [`close`](Self::close) returns an error.
    pub fn close(&mut self) {
        self.phase = Phase::Closed;
    }

    /// Builds the first handshake message: a session-authentication request
    /// encrypted with the gateway's fixed bootstrap key.
    ///
    /// # Errors
    ///
    /// Returns a message if authentication was already started or the session
    /// is closed.
    pub fn auth_request(&mut self) -> Result<Vec<u8>, String> {
        if !matches!(self.phase, Phase::Fresh) {
            return Err("session authentication already started or closed".into());
        }
        let request = encrypted_command(&STATIC_KEY, CMD_AUTH, &[0; 64])?;
        self.phase = Phase::AwaitAuth;
        Ok(request)
    }

    /// Consumes the gateway's authentication reply and stores the session key
    /// it carries.
    ///
    /// The session is closed if this fails.
    ///
    /// # Errors
    ///
    /// Returns a message if the session is not awaiting authentication, the
    /// reply is malformed, refused or for another command, or it omits the
    /// 32-byte session key.
    pub fn accept_auth(&mut self, raw: &[u8]) -> Result<(), String> {
        let previous = std::mem::replace(&mut self.phase, Phase::Closed);
        if !matches!(previous, Phase::AwaitAuth) {
            return Err("session is not awaiting authentication".into());
        }
        let frame = handshake_frame(raw, &STATIC_KEY, CMD_AUTH)?;
        let body = Zeroizing::new(frame.body);
        let key = body
            .get(66..98)
            .ok_or("response omitted the session key")?
            .try_into()
            .map_err(|_| "invalid session key")?;
        self.phase = Phase::Authenticated(Zeroizing::new(key));
        Ok(())
    }

    /// Builds the account-login message, encrypted with the session key.
    ///
    /// `login` must be a positive decimal integer without leading zeros that
    /// fits in a `u64`. `password` may be at most 236 UTF-16 code units and
    /// `server` 1 to 128, and neither may contain a NUL character; nothing is
    /// truncated.
    ///
    /// The session is closed if this fails.
    ///
    /// # Errors
    ///
    /// Returns a message if the session is not authenticated, if `login`,
    /// `password` or `server` violate the limits above, or if the command is
    /// too large to frame.
    pub fn login_request(
        &mut self,
        login: &str,
        password: &str,
        server: &str,
    ) -> Result<Vec<u8>, String> {
        let previous = std::mem::replace(&mut self.phase, Phase::Closed);
        let Phase::Authenticated(key) = previous else {
            return Err("session is not ready for account login".into());
        };
        if login.is_empty()
            || login.starts_with('0')
            || !login.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err("broker login must be a positive canonical decimal integer".into());
        }
        let login = login
            .parse::<u64>()
            .map_err(|_| "broker login exceeds unsigned 64-bit range")?;
        // The password occupies bytes 4..476 and the server bytes 480..736.
        // Reject truncation or overlap instead of silently changing credentials.
        if password.encode_utf16().count() > 236 || password.contains('\0') {
            return Err("password exceeds the login field or contains a null character".into());
        }
        if server.is_empty() || server.encode_utf16().count() > 128 || server.contains('\0') {
            return Err("server exceeds the login field or is empty".into());
        }
        let payload = Zeroizing::new(pack_login(login, password, server));
        let request = encrypted_command(&*key, CMD_LOGIN, &payload)?;
        self.phase = Phase::AwaitLogin(key);
        Ok(request)
    }

    /// Consumes the gateway's login reply and marks the session ready.
    ///
    /// The session is closed if this fails.
    ///
    /// # Errors
    ///
    /// Returns a message if the session is not awaiting login, or the reply is
    /// malformed, for another command, or carries a non-zero result code.
    pub fn accept_login(&mut self, raw: &[u8]) -> Result<(), String> {
        let previous = std::mem::replace(&mut self.phase, Phase::Closed);
        let Phase::AwaitLogin(key) = previous else {
            return Err("session is not awaiting account login".into());
        };
        handshake_frame(raw, &*key, CMD_LOGIN)?;
        self.phase = Phase::Ready(key);
        Ok(())
    }

    /// Decrypts and parses one message received after login.
    ///
    /// The session is closed if the message cannot be decoded.
    ///
    /// # Errors
    ///
    /// Returns a message if login is not complete or [`decode_wire`] fails.
    pub fn decode(&mut self, raw: &[u8]) -> Result<Frame, String> {
        let Phase::Ready(key) = &self.phase else {
            return Err("account login is not complete".into());
        };
        let result = decode_wire(raw, &**key);
        if result.is_err() {
            self.close();
        }
        result
    }

    /// Encrypts a read-only command for the gateway.
    ///
    /// Only the account, positions, deals, subscribe, rates, symbol-info,
    /// symbols and heartbeat commands are accepted; trading, authentication
    /// and login commands are refused (use [`encode_trade`](Self::encode_trade)
    /// for trades).
    ///
    /// # Errors
    ///
    /// Returns a message if login is not complete, `command` is not one of the
    /// supported read commands, or `body` is too large to frame.
    pub fn encode_read(&self, command: u16, body: &[u8]) -> Result<Vec<u8>, String> {
        let Phase::Ready(key) = &self.phase else {
            return Err("account login is not complete".into());
        };
        if !matches!(
            command,
            CMD_ACCOUNT
                | CMD_POSITIONS
                | CMD_DEALS
                | CMD_SUBSCRIBE
                | CMD_RATES
                | CMD_SYMBOL_INFO
                | CMD_SYMBOLS
                | CMD_HEARTBEAT
        ) {
            return Err("command is not a supported read operation".into());
        }
        encrypted_command(&**key, command, body)
    }

    /// Encrypt one client-initiated web-gateway trade operation (`CMD_TRADE = 12`)
    /// directly inside the browser WASM session using the broker session key.
    ///
    /// # Errors
    ///
    /// Returns a message if login is not complete or `body` is not exactly
    /// [`OP_SIZE`] bytes.
    pub fn encode_trade(&self, body: &[u8]) -> Result<Vec<u8>, String> {
        let Phase::Ready(key) = &self.phase else {
            return Err("account login is not complete".into());
        };
        if body.len() != OP_SIZE {
            return Err(format!("trade payload must be exactly {OP_SIZE} bytes"));
        }
        encrypted_command(&**key, CMD_TRADE, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [42; 32];

    fn response(key: &[u8], command: u16, code: u8, body: &[u8]) -> Vec<u8> {
        let mut plaintext = vec![0, 0];
        plaintext.extend(command.to_le_bytes());
        plaintext.push(code);
        plaintext.extend(body);
        pack_wire(&aes_encrypt(key, &plaintext).unwrap())
    }

    fn authenticate(session: &mut WireSession) {
        session.auth_request().unwrap();
        let mut auth = vec![0; 98];
        auth[66..98].copy_from_slice(&KEY);
        session
            .accept_auth(&response(&STATIC_KEY, CMD_AUTH, 0, &auth))
            .unwrap();
    }

    fn ready() -> WireSession {
        let mut session = WireSession::default();
        authenticate(&mut session);
        session
            .login_request("18446744073709551615", "password", "Broker-Demo")
            .unwrap();
        session
            .accept_login(&response(&KEY, CMD_LOGIN, 0, &[]))
            .unwrap();
        session
    }

    #[test]
    fn browser_handshake_and_reads_use_the_native_wire_format() {
        let mut session = WireSession::default();
        let request = session.auth_request().unwrap();
        let auth = aes_decrypt(&STATIC_KEY, &request[8..]).unwrap();
        assert_eq!(u16::from_le_bytes([auth[2], auth[3]]), CMD_AUTH);
        assert_eq!(&auth[4..], &[0; 64]);
        let mut body = vec![0; 98];
        body[66..98].copy_from_slice(&KEY);
        session
            .accept_auth(&response(&STATIC_KEY, CMD_AUTH, 0, &body))
            .unwrap();
        let request = session
            .login_request("18446744073709551615", "secret", "Broker-Demo")
            .unwrap();
        let login = aes_decrypt(&KEY, &request[8..]).unwrap();
        assert_eq!(&login[4 + 736..4 + 744], &u64::MAX.to_le_bytes());
        assert_eq!(from_utf16_le(&login[8..8 + 12]), "secret");
        assert!(session.encode_read(CMD_ACCOUNT, &[]).is_err());
        session
            .accept_login(&response(&KEY, CMD_LOGIN, 0, &[]))
            .unwrap();
        let request = session.encode_read(CMD_ACCOUNT, &[1, 2]).unwrap();
        let read = aes_decrypt(&KEY, &request[8..]).unwrap();
        assert_eq!(&read[2..], &[3, 0, 1, 2]);
        let frame = session
            .decode(&response(&KEY, CMD_ACCOUNT, 0, &[9, 8]))
            .unwrap();
        assert_eq!(
            (frame.cmd_id, frame.res_code, frame.body),
            (CMD_ACCOUNT, 0, vec![9, 8])
        );
    }

    #[test]
    fn malformed_or_refused_handshakes_close_without_exposing_response_data() {
        for raw in [
            vec![0; 9],
            response(&STATIC_KEY, CMD_AUTH, 11, b"private"),
            response(&STATIC_KEY, CMD_LOGIN, 0, &[]),
            response(&STATIC_KEY, CMD_AUTH, 0, &[0; 97]),
        ] {
            let mut session = WireSession::default();
            session.auth_request().unwrap();
            let error = session.accept_auth(&raw).unwrap_err();
            assert!(!error.contains("private"));
            assert!(session.auth_request().is_err());
            assert!(session.login_request("1", "secret", "Broker").is_err());
        }
    }

    #[test]
    fn invalid_credentials_are_never_truncated_or_reinterpreted() {
        for login in ["0", "01", "-1", "1.0", "18446744073709551616"] {
            let mut session = WireSession::default();
            authenticate(&mut session);
            assert!(session.login_request(login, "secret", "Broker").is_err());
        }
        for (password, server) in [
            ("x".repeat(237), "Broker".into()),
            ("secret".into(), "x".repeat(129)),
            ("secret\0hidden".into(), "Broker".into()),
        ] {
            let mut session = WireSession::default();
            authenticate(&mut session);
            assert!(session.login_request("1", &password, &server).is_err());
        }
    }

    #[test]
    fn read_session_cannot_emit_trades_or_be_reused_after_close() {
        let mut session = ready();
        for command in [CMD_TRADE, CMD_AUTH, CMD_LOGIN, u16::MAX] {
            assert!(session.encode_read(command, &[]).is_err());
        }
        session.close();
        assert!(session.encode_read(CMD_ACCOUNT, &[]).is_err());
        assert!(
            session
                .decode(&response(&KEY, CMD_ACCOUNT, 0, &[]))
                .is_err()
        );
        assert!(session.auth_request().is_err());
    }

    #[test]
    fn failed_login_or_corrupt_live_frame_erases_session_authority() {
        let mut session = WireSession::default();
        authenticate(&mut session);
        session.login_request("1", "secret", "Broker").unwrap();
        assert!(
            session
                .accept_login(&response(&KEY, CMD_LOGIN, 7, &[]))
                .is_err()
        );
        assert!(session.encode_read(CMD_ACCOUNT, &[]).is_err());
        let mut session = ready();
        assert!(session.decode(&[0; 9]).is_err());
        assert!(session.encode_read(CMD_ACCOUNT, &[]).is_err());
    }
}

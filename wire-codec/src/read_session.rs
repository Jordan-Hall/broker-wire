//! Offline, opaque authentication and synchronization state for a browser
//! session. `read` stays limited to read commands; `trade` frames one signed
//! trade request per request ID, and `take_trade_results` hands back the
//! broker's final results. Durable intent and reconciliation belong to the host.
use crate::{
    account::AccountState,
    cipher::{SessionCipher, startup_decrypt_default},
    error::{ProtocolError, Result},
    frame::{COMPRESSED, FINAL, Frame, MAX_PAYLOAD},
    handshake::{Handshake, Phase},
    profile::LoginProfile,
    reassembly::{Message, Reassembler},
    sync::{SynchronizedState, parse_synchronized_state},
};

enum State {
    Initial(Handshake),
    Hello(Handshake),
    Challenge(Handshake),
    Auth(Handshake),
    Authenticated(Handshake),
    Sync {
        handshake: Handshake,
        rx: SessionCipher,
        payload: Vec<u8>,
        build: i16,
    },
    Ready {
        rx: SessionCipher,
        tx: SessionCipher,
        account: AccountState,
        synchronized: Box<SynchronizedState>,
        observed: Box<crate::read_live_book::NativeLiveBook>,
        prices: Box<crate::read_quote_prices::QuotePrices>,
        baseline_account: AccountState,
        read_only: bool,
        messages: Reassembler,
    },
    Closed,
}

/// Offline state machine for authenticating, synchronizing, reading updates,
/// and framing signed trade requests over an externally managed transport.
///
/// Its `Debug` output prints only the current phase, sequence counter, and
/// buffered trade-result count.
pub struct NativeReadSession {
    state: State,
    profile: LoginProfile,
    login: u64,
    sequence: u16,
    /// Signs trade requests. Present only after synchronization, wiped on close.
    trade_key: Option<zeroize::Zeroizing<[u8; 32]>>,
    /// Request IDs framed on this session: one is never framed twice.
    trade_ids: std::collections::BTreeSet<i32>,
    /// Final trade results (command 55, type 35) not yet taken by the host.
    trade_results: Vec<crate::records::TradeResult>,
}

impl std::fmt::Debug for NativeReadSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeReadSession")
            .field("phase", &self.phase())
            .field("sequence", &self.sequence)
            .field("pending_trade_results", &self.trade_results.len())
            .finish_non_exhaustive()
    }
}
/// Final trade results kept for the host between reads.
const MAX_TRADE_RESULTS: usize = 1024;
fn error(message: &str) -> ProtocolError {
    ProtocolError::new(message)
}
fn account_valid(account: AccountState, login: u64) -> Result<()> {
    if account.login != login {
        return Err(error("native account identity mismatch"));
    }
    if ![account.balance, account.credit, account.blocked]
        .iter()
        .all(|value| value.is_finite())
    {
        return Err(error("nonfinite native account value"));
    }
    Ok(())
}
impl NativeReadSession {
    /// Create a new session in the `"initial"` phase after validating the
    /// canonical decimal `login`, password size, and `profile_json`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if `login` is not a positive canonical
    /// `u64`, if `password` exceeds 16 KiB, if `profile_json` exceeds 64 KiB
    /// or fails [`LoginProfile::from_json`], account, or build validation, or
    /// if `profile.server_build` is outside `1..=i16::MAX`.
    pub fn new(login: &str, password: &str, profile_json: &str) -> Result<Self> {
        let parsed = login
            .parse::<u64>()
            .map_err(|_| error("invalid canonical native login"))?;
        if parsed == 0 || parsed.to_string() != login {
            return Err(error("invalid canonical native login"));
        }
        // Resource bound only: password_hash retains the protocol's 16-unit semantics.
        if password.len() > 16 * 1024 {
            return Err(error("native password exceeds resource limit"));
        }
        if profile_json.len() > 65_536 {
            return Err(error("native login profile exceeds size limit"));
        }
        let profile = LoginProfile::from_json(profile_json)?;
        profile.account_mode(parsed)?;
        profile.validate_client_build(profile.client_build)?;
        if profile.server_build == 0 || profile.server_build > i16::MAX as u16 {
            return Err(error("unsupported expected server build"));
        }
        let handshake = Handshake::new(parsed, password, profile.client_build);
        Ok(Self {
            state: State::Initial(handshake),
            profile,
            login: parsed,
            sequence: 0,
            trade_key: None,
            trade_ids: Default::default(),
            trade_results: Vec::new(),
        })
    }
    fn transition<T>(
        &mut self,
        operation: impl FnOnce(&mut Self, State) -> Result<(State, T)>,
    ) -> Result<T> {
        let state = std::mem::replace(&mut self.state, State::Closed);
        let (next, result) = operation(self, state)?;
        self.state = next;
        Ok(result)
    }
    fn sequence(&mut self) -> u16 {
        self.sequence = self.sequence.wrapping_add(1).max(1);
        self.sequence
    }
    /// Current session phase name (`"initial"`, `"hello"`, `"challenge"`,
    /// `"auth"`, `"authenticated"`, `"sync"`, `"ready"`, or `"closed"`).
    pub fn phase(&self) -> &'static str {
        match self.state {
            State::Initial(_) => "initial",
            State::Hello(_) => "hello",
            State::Challenge(_) => "challenge",
            State::Auth(_) => "auth",
            State::Authenticated(_) => "authenticated",
            State::Sync { .. } => "sync",
            State::Ready { .. } => "ready",
            State::Closed => "closed",
        }
    }
    /// Transition the session to `"closed"`, dropping session ciphers and
    /// wiping the trade signing key and buffered trade results.
    pub fn close(&mut self) {
        self.state = State::Closed;
        self.trade_key = None;
        self.trade_results.clear();
    }
    /// Produce the encrypted command 0 hello frame and advance from
    /// `"initial"` to `"hello"`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] and closes the session if called out of order.
    pub fn hello(&mut self, nonce: u8, random: u32) -> Result<Frame> {
        self.transition(|this, state| {
            let State::Initial(mut handshake) = state else {
                return Err(error("hello out of order"));
            };
            let frame = handshake.hello(nonce, random, this.sequence())?;
            Ok((State::Hello(handshake), frame))
        })
    }
    /// Produce the encrypted command 1 authentication frame and advance from
    /// `"challenge"` to `"auth"`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] and closes the session if called out of
    /// order, if `challenge` is not 16 bytes, or if `otp` exceeds 16 KiB.
    pub fn auth(&mut self, challenge: &[u8], nonce: u16, otp: Option<&str>) -> Result<Frame> {
        self.transition(|this, state| {
            let State::Challenge(mut handshake) = state else {
                return Err(error("auth out of order"));
            };
            let challenge = challenge
                .try_into()
                .map_err(|_| error("authentication challenge must be 16 bytes"))?;
            if otp.is_some_and(|value| value.len() > 16 * 1024) {
                return Err(error("OTP exceeds resource limit"));
            }
            let frame = handshake.auth(challenge, nonce, otp, this.sequence())?;
            Ok((State::Auth(handshake), frame))
        })
    }
    /// Compute challenge answers from the profile, produce the encrypted
    /// command 12 synchronization frame, and advance from `"authenticated"` to
    /// `"sync"`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] and closes the session if called out of
    /// order, if `unix_seconds` is negative, or if profile challenge answers
    /// or session cipher initialization fail.
    pub fn sync(&mut self, unix_seconds: i64) -> Result<Frame> {
        self.transition(|this, state| {
            let State::Authenticated(mut handshake) = state else {
                return Err(error("sync out of order"));
            };
            if unix_seconds < 0 {
                return Err(error("invalid synchronization time"));
            }
            let result = handshake
                .authentication_result()
                .ok_or_else(|| error("missing authentication result"))?;
            let build = result.secondary_build;
            let (a, b) = this.profile.answers(this.profile.client_build, result)?;
            let values = handshake.login_values(a, b)?;
            let rx = SessionCipher::new(
                handshake
                    .session_key()
                    .ok_or_else(|| error("missing session key"))?,
            )?;
            let sequence = this.sequence();
            let frame = handshake.sync(
                unix_seconds,
                &values,
                Some(this.profile.environment()),
                sequence,
            )?;
            Ok((
                State::Sync {
                    handshake,
                    rx,
                    payload: Vec::new(),
                    build,
                },
                frame,
            ))
        })
    }
    /// Consume one inbound wire [`Frame`], decrypting, decompressing,
    /// reassembling, and advancing the session state machine.
    ///
    /// Returns `Ok(Some(message))` when a complete post-synchronization
    /// [`Message`] is assembled in the `"ready"` phase, or `Ok(None)` for
    /// handshake/sync progress, empty keepalive frames, or incomplete fragments.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] and closes the session on invalid flags or
    /// payload bounds, unexpected commands or sequences, authentication or
    /// certificate-required rejections, decompression or size-limit errors, or
    /// malformed account, book, or quote payloads.
    pub fn accept(&mut self, frame: &Frame) -> Result<Option<Message>> {
        self.transition(|this, state| {
            if frame.payload.len() > MAX_PAYLOAD || frame.flags & !(FINAL | COMPRESSED) != 0 {
                return Err(error("invalid native packet bounds/flags"));
            }
            match state {
                State::Hello(mut handshake) | State::Auth(mut handshake) => {
                    let expected = if handshake.phase() == Phase::HelloSent {
                        0
                    } else {
                        1
                    };
                    if frame.command != expected
                        || frame.sequence != this.sequence
                        || frame.flags != FINAL
                    {
                        return Err(error("unexpected authentication reply frame"));
                    }
                    let plain = zeroize::Zeroizing::new(startup_decrypt_default(&frame.payload));
                    if expected == 0 {
                        handshake.on_challenge(&plain)?;
                        Ok((State::Challenge(handshake), None))
                    } else {
                        handshake.on_auth_result(&plain)?;
                        if handshake.phase() != Phase::SessionKeysReady {
                            return Err(error(
                                "certificate authentication is unsupported by native read session",
                            ));
                        }
                        Ok((State::Authenticated(handshake), None))
                    }
                }
                State::Sync {
                    mut handshake,
                    mut rx,
                    mut payload,
                    build,
                } => {
                    if frame.command == 10 && frame.payload.is_empty() {
                        return Ok((
                            State::Sync {
                                handshake,
                                rx,
                                payload,
                                build,
                            },
                            None,
                        ));
                    }
                    if frame.command != 12 || frame.sequence != this.sequence {
                        return Err(error("unexpected synchronization packet"));
                    }
                    let remaining = crate::compression::MAX_MESSAGE - payload.len();
                    let plain = rx.decrypt(&frame.payload);
                    let plain = if frame.is_compressed() {
                        crate::compression::decompress_payload(&plain, remaining)?
                    } else {
                        plain
                    };
                    if plain.len() > remaining {
                        return Err(error("synchronization exceeds size limit"));
                    }
                    payload.extend(plain);
                    if !frame.is_final() {
                        return Ok((
                            State::Sync {
                                handshake,
                                rx,
                                payload,
                                build,
                            },
                            None,
                        ));
                    }
                    let synchronized = Box::new(parse_synchronized_state(&payload, build)?);
                    let account = synchronized.account;
                    let observed = Box::new(crate::read_live_book::NativeLiveBook::from_sync(
                        &synchronized,
                    )?);
                    let mut prices = Box::new(crate::read_quote_prices::QuotePrices::default());
                    prices.sync_catalog(&synchronized.symbols)?;
                    account_valid(account, this.login)?;
                    let read_only = account.is_read_only() || this.profile.read_only(this.login)?;
                    let tx = handshake.take_send_cipher()?;
                    this.trade_key = handshake.trade_key().copied().map(zeroize::Zeroizing::new);
                    Ok((
                        State::Ready {
                            rx,
                            tx,
                            account,
                            synchronized,
                            observed,
                            prices,
                            baseline_account: account,
                            read_only,
                            messages: Reassembler::new(crate::compression::MAX_MESSAGE, 16),
                        },
                        None,
                    ))
                }
                State::Ready {
                    mut rx,
                    tx,
                    mut account,
                    mut synchronized,
                    mut observed,
                    mut prices,
                    baseline_account,
                    mut read_only,
                    mut messages,
                } => {
                    if frame.command == 10 && frame.payload.is_empty() {
                        return Ok((
                            State::Ready {
                                rx,
                                tx,
                                account,
                                synchronized,
                                observed,
                                prices,
                                baseline_account,
                                read_only,
                                messages,
                            },
                            None,
                        ));
                    }
                    // 108 is the broker's receipt of a trade request this session sent.
                    if !matches!(
                        frame.command,
                        10 | 32 | 50 | 51 | 52 | 55 | 101 | 102 | 105 | 108
                    ) {
                        return Err(error("unexpected native read reply command"));
                    }
                    let remaining = crate::compression::MAX_MESSAGE
                        .checked_sub(messages.buffered_len())
                        .ok_or_else(|| error("native read buffer exceeds size limit"))?;
                    let plain = rx.decrypt(&frame.payload);
                    let plain = if frame.is_compressed() {
                        crate::compression::decompress_payload(&plain, remaining)?
                    } else {
                        plain
                    };
                    if plain.len() > remaining {
                        return Err(error("native read buffer exceeds size limit"));
                    }
                    let message = messages.push(frame, &plain)?;
                    if let Some(message) = &message {
                        if message.command == 55 && message.payload.first() == Some(&35) {
                            for result in
                                crate::records::TradeResult::decode_update(&message.payload)?
                            {
                                // Provisional results (below 10004) are not outcomes.
                                if result.is_final() {
                                    if this.trade_results.len() >= MAX_TRADE_RESULTS {
                                        this.trade_results.remove(0);
                                    }
                                    this.trade_results.push(result);
                                }
                            }
                        }
                        if message.command == 55 {
                            observed.push(&message.payload)?;
                            if message.payload.first() == Some(&7) {
                                prices.sync_catalog(&observed.symbols()?)?;
                            }
                            if let crate::updates::Update::Account(accounts) =
                                crate::updates::decode_update(&message.payload)?
                            {
                                for updated in accounts {
                                    account_valid(updated, this.login)?;
                                    read_only |= updated.is_read_only();
                                    account = updated;
                                    synchronized.account = updated;
                                }
                            }
                        }
                        if matches!(message.command, 50 | 51) && prices.has_catalog()? {
                            prices.push(&message.payload, message.command)?;
                        }
                    }
                    Ok((
                        State::Ready {
                            rx,
                            tx,
                            account,
                            synchronized,
                            observed,
                            prices,
                            baseline_account,
                            read_only,
                            messages,
                        },
                        message,
                    ))
                }
                _ => Err(error("native packet out of order")),
            }
        })
    }
    /// Encrypt a read-only session request (`command` in `{10, 51, 52, 101,
    /// 102, 105}`) once synchronized.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] and closes the session if not `"ready"`, if
    /// `command` is not an allowed read command, or if `payload` exceeds
    /// [`MAX_PAYLOAD`].
    pub fn read(&mut self, command: u8, payload: &[u8]) -> Result<Frame> {
        self.transition(|this, state| {
            let State::Ready {
                rx,
                mut tx,
                account,
                synchronized,
                observed,
                prices,
                baseline_account,
                read_only,
                messages,
            } = state
            else {
                return Err(error("native read requires synchronized account"));
            };
            if !matches!(command, 10 | 51 | 52 | 101 | 102 | 105) || payload.len() > MAX_PAYLOAD {
                return Err(error("native read command/payload refused"));
            }
            let frame = Frame::new(command, this.sequence(), FINAL, tx.encrypt(payload));
            Ok((
                State::Ready {
                    rx,
                    tx,
                    account,
                    synchronized,
                    observed,
                    prices,
                    baseline_account,
                    read_only,
                    messages,
                },
                frame,
            ))
        })
    }
    /// Build, sign and encrypt one trade request (command 108).
    ///
    /// `command_json` is a JSON trade command. A refusal (an error
    /// starting "refused `<code>`: ") means no frame was produced, so nothing
    /// can have been sent. A returned frame must be written at most once; the
    /// request ID is spent here, so the same ID is never framed twice.
    /// Results arrive later through `take_trade_results`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if `command_json` is invalid, `request_id`
    /// was already used, the session is not `"ready"` or is read-only, no
    /// trade signing key is present, or command validation refuses the order.
    /// Pre-framing refusals keep the session in `"ready"`.
    pub fn trade(
        &mut self,
        request_id: i32,
        command_json: &str,
        bid: f64,
        ask: f64,
    ) -> Result<Frame> {
        let command: crate::browser_trade::TradeCommand = serde_json::from_str(command_json)
            .map_err(|_| error("refused 10013: invalid trade command"))?;
        if self.trade_ids.contains(&request_id) {
            return Err(error(
                "refused 10013: trade request ID already used on this session",
            ));
        }
        let key = self.trade_key.clone();
        let login = self.login;
        let State::Ready {
            observed,
            read_only,
            synchronized,
            ..
        } = &self.state
        else {
            return Err(error("native trade requires a synchronized account"));
        };
        if *read_only {
            return Err(error("refused 10017: account is read-only"));
        }
        let key =
            key.ok_or_else(|| error("refused 10017: no trade signing key for this session"))?;
        let quote =
            (bid.is_finite() && ask.is_finite() && bid > 0.0 && ask >= bid).then_some((bid, ask));
        let offset = synchronized
            .server_timezone_minutes
            .filter(|minutes| (-840..=840).contains(minutes))
            .map(|minutes| i64::from(minutes) * 60);
        let lookup = |name: &str| observed.symbol_named(name);
        let cx = crate::browser_trade::Context {
            login,
            request_id,
            symbol: &lookup,
            position: command
                .position_ticket()
                .and_then(|ticket| observed.position(ticket)),
            order: command
                .order_ticket()
                .and_then(|ticket| observed.order(ticket)),
            quote,
            server_offset_seconds: offset,
        };
        let record = crate::browser_trade::trade_record(&command, &cx).map_err(|refusal| {
            error(&format!("refused {}: {}", refusal.retcode, refusal.message))
        })?;
        let body = crate::trade::make_signed_trade_payload(&record, &key)?;
        let payload = crate::compression::make_compressed_payload(&body)?;
        self.trade_ids.insert(request_id);
        self.transition(|this, state| {
            let State::Ready {
                rx,
                mut tx,
                account,
                synchronized,
                observed,
                prices,
                baseline_account,
                read_only,
                messages,
            } = state
            else {
                return Err(error("native trade requires a synchronized account"));
            };
            let frame = Frame::new(
                crate::frame::command::TRADE_REQUEST,
                this.sequence(),
                FINAL | COMPRESSED,
                tx.encrypt(&payload),
            );
            Ok((
                State::Ready {
                    rx,
                    tx,
                    account,
                    synchronized,
                    observed,
                    prices,
                    baseline_account,
                    read_only,
                    messages,
                },
                frame,
            ))
        })
    }
    /// Final trade results received since the last call, oldest first.
    pub fn take_trade_results(&mut self) -> Vec<crate::records::TradeResult> {
        std::mem::take(&mut self.trade_results)
    }
    /// Serialize the baseline synchronized snapshot captured on entering
    /// `"ready"` to JSON.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] and closes the session if not `"ready"` or
    /// if serialization fails.
    pub fn initial_snapshot_json(&mut self) -> Result<String> {
        self.transition(|this, state| {
            let State::Ready {
                ref synchronized,
                baseline_account,
                ..
            } = state
            else {
                return Err(error("native snapshot not synchronized"));
            };
            let projection = crate::read_snapshot::initial_snapshot_json(
                synchronized,
                baseline_account,
                this.profile.server(),
                this.profile.account_mode(this.login)?,
                baseline_account.is_read_only() || this.profile.read_only(this.login)?,
            )?;
            Ok((state, projection))
        })
    }
    /// Serialize the live observed order, position, and symbol book to JSON.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] and closes the session if not `"ready"` or
    /// if serialization fails.
    pub fn live_book_json(&mut self) -> Result<String> {
        self.transition(|_, state| {
            let State::Ready { ref observed, .. } = state else {
                return Err(error("native observed book not synchronized"));
            };
            let projection = observed.json()?;
            Ok((state, projection))
        })
    }
    /// Serialize the latest observed bid/ask quote prices to JSON.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] and closes the session if not `"ready"` or
    /// if serialization fails.
    pub fn quote_prices_json(&mut self) -> Result<String> {
        self.transition(|_, state| {
            let State::Ready { ref prices, .. } = state else {
                return Err(error("native quote prices not synchronized"));
            };
            let projection = prices.json()?;
            Ok((state, projection))
        })
    }
    /// Serialize the current account balance, credit, leverage, trade flags,
    /// and read-only status to JSON.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] and closes the session if not `"ready"` or
    /// if profile validation fails.
    pub fn account_json(&mut self) -> Result<String> {
        self.transition(|this, state| {
            let State::Ready { ref account, read_only, .. } = state else { return Err(error("native account not synchronized")); };
            let projection = serde_json::json!({"login":account.login.to_string(),"server":this.profile.server(),"mode":this.profile.account_mode(this.login)?,"balance":account.balance,"credit":account.credit,"blocked":account.blocked,"leverage":account.leverage,"trade_flags":account.trade_flags,"read_only":read_only}).to_string();
            Ok((state, projection))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cipher::startup_encrypt_default, compression::make_compressed_payload,
        keys::derive_session_key, tlv::encode_tlvs,
    };
    const PASSWORD: &str = "SyntheticPassword";
    fn profile(login: u64) -> String {
        serde_json::json!({"client_build":6182,"server_build":5830,"environment":"synthetic","account":{"login":login,"mode":"demo","server":"SyntheticBroker-Demo"}}).to_string()
    }
    fn new_session(login: u64) -> NativeReadSession {
        NativeReadSession::new(&login.to_string(), PASSWORD, &profile(login)).unwrap()
    }
    fn authentication(session: &mut NativeReadSession, status: i32) {
        let hello = session.hello(1, 2).unwrap();
        let mut challenge = vec![0; 32];
        challenge[8..24].fill(3);
        session
            .accept(&Frame::new(
                0,
                hello.sequence,
                FINAL,
                startup_encrypt_default(&challenge),
            ))
            .unwrap();
        let auth = session.auth(&[4; 16], 5, None).unwrap();
        let mut result = vec![0; 44];
        result[4..8].copy_from_slice(&status.to_le_bytes());
        result[24..26].copy_from_slice(&5830i16.to_le_bytes());
        result[26..28].copy_from_slice(&5830i16.to_le_bytes());
        let program = |words: &[u64]| words.iter().flat_map(|word| word.to_le_bytes()).collect();
        result.extend(encode_tlvs(&[
            (7, vec![0; 16]),
            (
                0,
                "SyntheticBroker-Demo"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            ),
            (28, program(&[113 << 11, 123, 456, 106 << 11, 0, 0])),
            (35, program(&[127 << 17, 654, 321, 114 << 17, 0, 0])),
        ]));
        let accepted = session.accept(&Frame::new(
            1,
            auth.sequence,
            FINAL,
            startup_encrypt_default(&result),
        ));
        if status == 0 {
            accepted.unwrap();
        } else {
            assert!(accepted.is_err());
            assert_eq!(session.phase(), "closed");
        }
    }
    fn payload(login: u64, balance: f64) -> Vec<u8> {
        let mut payload = vec![0; 4];
        payload.push(37);
        let mut record = vec![0; crate::account::ACCOUNT_REC_SIZE];
        record[..8].copy_from_slice(&login.to_le_bytes());
        record[1836..1844].copy_from_slice(&balance.to_le_bytes());
        payload.extend(record);
        payload
    }
    fn ready(login: u64) -> (NativeReadSession, SessionCipher, SessionCipher) {
        let mut session = new_session(login);
        authentication(&mut session, 0);
        let sync = session.sync(1000).unwrap();
        let key = derive_session_key(login, PASSWORD, &[0; 16]).unwrap();
        let mut server_rx = SessionCipher::new(&key).unwrap();
        let mut server_tx = SessionCipher::new(&key).unwrap();
        let decoded = server_rx.decrypt(&sync.payload);
        assert!(crate::tlv::parse_tlvs(&decoded).is_ok());
        let bytes = payload(login, 812.5);
        for (part, flags) in [(&bytes[..2], COMPRESSED), (&bytes[2..], COMPRESSED | FINAL)] {
            let body = server_tx.encrypt(&make_compressed_payload(part).unwrap());
            session
                .accept(&Frame::new(12, sync.sequence, flags, body))
                .unwrap();
            if flags == COMPRESSED {
                session.accept(&Frame::new(10, 0, FINAL, vec![])).unwrap();
            }
        }
        assert_eq!(session.phase(), "ready");
        (session, server_rx, server_tx)
    }
    #[test]
    fn full_u64_compressed_sync_and_independent_cipher_continuity() {
        let (mut session, mut rx, mut tx) = ready(u64::MAX);
        let account: serde_json::Value =
            serde_json::from_str(&session.account_json().unwrap()).unwrap();
        assert_eq!(account["login"], u64::MAX.to_string());
        assert_eq!(account["balance"], 812.5);
        let first = session.read(51, b"first").unwrap();
        let second = session.read(52, b"second").unwrap();
        assert_eq!(rx.decrypt(&first.payload), b"first");
        assert_eq!(rx.decrypt(&second.payload), b"second");
        let reply = session
            .accept(&Frame::new(50, 0, FINAL, tx.encrypt(b"ticks")))
            .unwrap()
            .unwrap();
        assert_eq!(reply.payload, b"ticks");
        session.close();
        assert!(session.read(51, b"").is_err());
    }
    #[test]
    fn startup_sequences_flags_and_failed_states_are_consumed() {
        for flags in [0, FINAL | COMPRESSED, FINAL | 8] {
            let mut session = new_session(12345);
            let hello = session.hello(1, 2).unwrap();
            assert!(
                session
                    .accept(&Frame::new(0, hello.sequence, flags, vec![]))
                    .is_err()
            );
            assert_eq!(session.phase(), "closed");
        }
        let mut session = new_session(12345);
        let hello = session.hello(1, 2).unwrap();
        assert!(
            session
                .accept(&Frame::new(0, hello.sequence + 1, FINAL, vec![]))
                .is_err()
        );
        assert!(session.hello(1, 2).is_err());
        for login in ["0", "01", "+1", "18446744073709551616"] {
            assert!(NativeReadSession::new(login, PASSWORD, &profile(1)).is_err());
        }
        assert!(NativeReadSession::new("2", PASSWORD, &profile(1)).is_err());
        let mut session = new_session(12345);
        assert!(session.auth(&[0; 16], 0, None).is_err());
        assert_eq!(session.phase(), "closed");
    }
    #[test]
    fn certificate_and_auth_rejection_close_without_sync() {
        for status in [1003, 1] {
            let mut session = new_session(12345);
            authentication(&mut session, status);
            assert!(session.sync(1000).is_err());
        }
    }
    #[test]
    fn sync_identity_sequence_status_and_nonfinite_values_fail_closed() {
        for (login, delta, balance, status) in [
            (12346, 0, 1.0, 0),
            (12345, 1, 1.0, 0),
            (12345, 0, f64::NAN, 0),
            (12345, 0, 1.0, 1),
        ] {
            let mut session = new_session(12345);
            authentication(&mut session, 0);
            let sync = session.sync(1000).unwrap();
            let key = derive_session_key(12345, PASSWORD, &[0; 16]).unwrap();
            let mut tx = SessionCipher::new(&key).unwrap();
            let mut bytes = payload(login, balance);
            bytes[..4].copy_from_slice(&i32::to_le_bytes(status));
            assert!(
                session
                    .accept(&Frame::new(
                        12,
                        sync.sequence + delta,
                        FINAL,
                        tx.encrypt(&bytes)
                    ))
                    .is_err()
            );
            assert_eq!(session.phase(), "closed");
        }
    }
    #[test]
    fn mutations_refused_and_account_updates_keep_identity_and_readonly_sticky() {
        for command in [107, 108, 0, 1, 12] {
            let (mut session, _, _) = ready(12345);
            assert!(session.read(command, b"").is_err());
            assert_eq!(session.phase(), "closed");
        }
        let (mut session, _, mut tx) = ready(12345);
        for flags in [8i32, 0] {
            let mut bytes = vec![19];
            bytes.extend(1i32.to_le_bytes());
            bytes.extend([0; 216]);
            let mut account = payload(12345, 99.0)[5..].to_vec();
            account[456..460].copy_from_slice(&flags.to_le_bytes());
            bytes.extend(account);
            session
                .accept(&Frame::new(55, 0, FINAL, tx.encrypt(&bytes)))
                .unwrap();
            let account: serde_json::Value =
                serde_json::from_str(&session.account_json().unwrap()).unwrap();
            assert_eq!(account["read_only"], true);
        }
        let mut bytes = vec![19];
        bytes.extend(1i32.to_le_bytes());
        bytes.extend([0; 216]);
        bytes.extend(&payload(12346, 99.0)[5..]);
        assert!(
            session
                .accept(&Frame::new(55, 0, FINAL, tx.encrypt(&bytes)))
                .is_err()
        );
        assert_eq!(session.phase(), "closed");
    }
    #[test]
    fn trade_refusals_produce_no_frame_and_keep_the_session() {
        let (mut session, _, _) = ready(12345);
        let market = r#"{"type":"market","symbol":"XAUUSD","side":"buy","volume":0.01}"#;
        for (command, id) in [
            (market, 1),
            ("not json", 2),
            (r#"{"type":"close_position","ticket":5}"#, 3),
        ] {
            let refused = session
                .trade(id, command, 1.0, 1.1)
                .unwrap_err()
                .to_string();
            assert!(refused.contains("refused 10"), "{refused}");
            assert_eq!(session.phase(), "ready");
        }
        assert!(session.take_trade_results().is_empty());
        session.close();
        assert!(session.trade(4, market, 1.0, 1.1).is_err());
        let mut unready = new_session(12345);
        assert!(unready.trade(1, market, 1.0, 1.1).is_err());
    }
    #[test]
    fn initial_snapshot_does_not_change_with_account_updates() {
        let (mut session, _, mut tx) = ready(u64::MAX);
        let baseline = session.initial_snapshot_json().unwrap();
        let mut bytes = vec![19];
        bytes.extend(1i32.to_le_bytes());
        bytes.extend([0; 216]);
        let mut account = payload(u64::MAX, 99.0)[5..].to_vec();
        account[456..460].copy_from_slice(&8i32.to_le_bytes());
        bytes.extend(account);
        session
            .accept(&Frame::new(55, 0, FINAL, tx.encrypt(&bytes)))
            .unwrap();
        assert_eq!(session.initial_snapshot_json().unwrap(), baseline);
        let current: serde_json::Value =
            serde_json::from_str(&session.account_json().unwrap()).unwrap();
        assert_eq!(current["balance"], 99.0);
        assert_eq!(current["read_only"], true);
        let initial: serde_json::Value = serde_json::from_str(&baseline).unwrap();
        assert_eq!(initial["account"]["balance"], 812.5);
        assert_eq!(initial["account"]["read_only"], false);
        let mut unready = new_session(12345);
        assert!(unready.initial_snapshot_json().is_err());
        assert_eq!(unready.phase(), "closed");
    }
    #[test]
    fn encrypted_book_pushes_preserve_baseline_and_close_on_malformed_suffix() {
        let (mut session, _, mut tx) = ready(u64::MAX);
        let baseline = session.initial_snapshot_json().unwrap();
        let mut bytes = vec![0; 793];
        bytes[0] = 31;
        bytes[1..5].copy_from_slice(&1i32.to_le_bytes());
        bytes[157..165].copy_from_slice(&u64::MAX.to_le_bytes());
        bytes[157 + 88..157 + 90].copy_from_slice(&('X' as u16).to_le_bytes());
        bytes[157 + 184..157 + 188].copy_from_slice(&8i32.to_le_bytes());
        bytes[157 + 260..157 + 268].copy_from_slice(&u64::MAX.to_le_bytes());
        session
            .accept(&Frame::new(55, 0, FINAL, tx.encrypt(&bytes)))
            .unwrap();
        let observed: serde_json::Value =
            serde_json::from_str(&session.live_book_json().unwrap()).unwrap();
        assert_eq!(observed["orders"][0]["ticket"], u64::MAX.to_string());
        assert_eq!(observed["orders"][0]["volume_units"], u64::MAX.to_string());
        assert_eq!(observed["orders"][0]["kind"], 8);
        assert_eq!(session.initial_snapshot_json().unwrap(), baseline);
        bytes.push(0);
        assert!(
            session
                .accept(&Frame::new(55, 0, FINAL, tx.encrypt(&bytes)))
                .is_err()
        );
        assert_eq!(session.phase(), "closed");
        assert!(session.live_book_json().is_err());
    }
    #[test]
    fn encrypted_catalog_and_sparse_quote_prices_clear_zero_and_changed_precision() {
        let (mut session, _, mut tx) = ready(u64::MAX);
        let baseline = session.initial_snapshot_json().unwrap();
        let mut catalog = vec![0; 3353];
        catalog[0] = 7;
        catalog[1..5].copy_from_slice(&1i32.to_le_bytes());
        catalog[45..47].copy_from_slice(&('X' as u16).to_le_bytes());
        catalog[1461..1465].copy_from_slice(&2i32.to_le_bytes());
        catalog[1481..1485].copy_from_slice(&7i32.to_le_bytes());
        session
            .accept(&Frame::new(55, 0, FINAL, tx.encrypt(&catalog)))
            .unwrap();
        let packet = |fields: &[(u32, i128)]| {
            crate::quotes::encode_quote(
                &crate::quotes::QuoteInput {
                    symbol_id: 7,
                    seconds: 10,
                    mask: fields.iter().fold(0, |mask, (bit, _)| mask | (1u64 << bit)),
                    values: fields.iter().copied().collect(),
                    ..Default::default()
                },
                50,
            )
            .unwrap()
        };
        session
            .accept(&Frame::new(
                50,
                0,
                FINAL,
                tx.encrypt(&packet(&[(0, 12300), (1, 12400)])),
            ))
            .unwrap();
        let view: serde_json::Value =
            serde_json::from_str(&session.quote_prices_json().unwrap()).unwrap();
        assert_eq!(
            view["quotes"][0]["price"],
            serde_json::json!({"state":"quoted","bid":123.0,"ask":124.0})
        );
        session
            .accept(&Frame::new(50, 0, FINAL, tx.encrypt(&packet(&[(0, 0)]))))
            .unwrap();
        let view: serde_json::Value =
            serde_json::from_str(&session.quote_prices_json().unwrap()).unwrap();
        assert_eq!(view["quotes"][0]["price"]["state"], "nonpositive");
        catalog[1461..1465].copy_from_slice(&3i32.to_le_bytes());
        session
            .accept(&Frame::new(55, 0, FINAL, tx.encrypt(&catalog)))
            .unwrap();
        let view: serde_json::Value =
            serde_json::from_str(&session.quote_prices_json().unwrap()).unwrap();
        assert_eq!(view["quotes"], serde_json::json!([]));
        assert_eq!(session.initial_snapshot_json().unwrap(), baseline);
        assert!(
            session
                .accept(&Frame::new(50, 0, FINAL, tx.encrypt(&vec![0; 65537])))
                .is_err()
        );
        assert_eq!(session.phase(), "closed");
        assert!(session.quote_prices_json().is_err());
    }
    #[test]
    fn fragmented_reads_interleave_with_shared_plaintext_budget() {
        let (mut session, _, mut tx) = ready(12345);
        for (command, sequence, flags, bytes, expected) in [
            (101, 4, 0, b"one".as_slice(), None),
            (102, 5, 0, b"two".as_slice(), None),
            (101, 4, FINAL, b"end".as_slice(), Some(b"oneend".as_slice())),
            (102, 5, FINAL, b"end".as_slice(), Some(b"twoend".as_slice())),
        ] {
            let message = session
                .accept(&Frame::new(command, sequence, flags, tx.encrypt(bytes)))
                .unwrap();
            assert_eq!(
                message.as_ref().map(|value| value.payload.as_slice()),
                expected
            );
        }
        let State::Ready {
            messages,
            synchronized,
            account,
            ..
        } = &mut session.state
        else {
            panic!("missing ready state");
        };
        assert_eq!(messages.buffered_len(), 0);
        assert_eq!(synchronized.account, *account);
        let limit = vec![0; crate::compression::MAX_MESSAGE];
        messages
            .push(&Frame::new(101, 6, 0, vec![]), &limit)
            .unwrap();
        drop(limit);
        let encrypted = tx.encrypt(&crate::compression::make_compressed_payload(b"x").unwrap());
        assert!(
            session
                .accept(&Frame::new(102, 7, COMPRESSED | FINAL, encrypted))
                .is_err()
        );
        assert_eq!(session.phase(), "closed");
    }
    #[test]
    fn account_query_failure_consumes_handshake_and_profile_builds_preflight() {
        let mut session = new_session(12345);
        assert!(session.account_json().is_err());
        assert_eq!(session.phase(), "closed");
        for build in [0, 32768] {
            let profile = profile(12345).replace(
                "\"server_build\":5830",
                &format!("\"server_build\":{build}"),
            );
            assert!(NativeReadSession::new("12345", PASSWORD, &profile).is_err());
        }
        assert!(NativeReadSession::new("12345", &"p".repeat(129), &profile(12345)).is_ok());
        assert!(
            NativeReadSession::new("12345", &"p".repeat(16 * 1024 + 1), &profile(12345)).is_err()
        );
    }
}

//! Blocking TCP broker session client built on `broker-wire-codec`.
//!
//! Direct broker TCP authentication, synchronization, market data, history,
//! and trading. Network access is gated behind the `live` Cargo feature;
//! without `live` this crate compiles empty and opens no sockets.
//!
//! # Architecture
//!
//! - `connection`: bounded TCP framing and per-read timeouts (`Connection`).
//! - `endpoints`: bootstrap seed pool plus broker-advertised failover routes (`EndpointPool`).
//! - `Session`: wire-level authentication, synchronization, encrypted requests,
//!   signed trade submission, and message reassembly.
//! - `client`: high-level `client::Client` that maintains live quotes, depth
//!   updates, account/order/position state, margin calculation, paginated
//!   history (`BarRequest`, `DealRequest`, `TickWalk`), and trade-result
//!   correlation.
//!
//! ## The broker-wire crate family
//!
//! The crates are published from one repository, <https://github.com/Jordan-Hall/broker-wire>:
//!
//! - [`broker-wire`](https://docs.rs/broker-wire): the umbrella crate re-exporting the others behind Cargo features.
//! - [`broker-wire-codec`](https://docs.rs/broker-wire-codec): offline binary wire-protocol codecs: framing, handshake, compression, quotes, bars, ticks, depth, margin and signed trade records.
//! - [`broker-wire-session`](https://docs.rs/broker-wire-session) **(this crate)**: blocking TCP broker session client built on the codec (network use needs the `live` feature).
//! - [`broker-wire-webterm`](https://docs.rs/broker-wire-webterm): async WebSocket web-gateway client and `wasm32` browser codec.
//! - [`broker-wire-fix`](https://docs.rs/broker-wire-fix): zero-dependency FIX 4.4 / 5.0 SP2 / FIXT.1.1 protocol engine.
//! - [`broker-wire-openapi`](https://docs.rs/broker-wire-openapi): zero-dependency Protobuf Open API framing codec and blocking client.

#![cfg(feature = "live")]

use broker_wire_codec::account::AccountState;
use broker_wire_codec::auth::{AuthSummary, parse_auth_result};
use broker_wire_codec::cipher::SessionCipher;
use broker_wire_codec::compression::{MAX_MESSAGE, decompress_payload};
use broker_wire_codec::error::{ProtocolError, Result};
use broker_wire_codec::frame::{FINAL, Frame, command};
use broker_wire_codec::handshake::{Handshake, Phase};
use broker_wire_codec::reassembly::{Message, Reassembler};
use broker_wire_codec::sync::{SynchronizedState, parse_synchronized_state};
use std::net::ToSocketAddrs;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub mod client;
pub mod connection;
pub mod endpoints;
/// Re-export of [`broker_wire_codec`] for wire record types and request builders.
pub use broker_wire_codec as protocol;
pub use broker_wire_codec::LoginProfile;
use connection::{Connection, IO_TIMEOUT, SYNC_LIMIT};

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::getrandom(&mut bytes)
        .map_err(|_| ProtocolError::new("operating-system entropy unavailable"))?;
    Ok(bytes)
}

enum State {
    Connected,
    Authenticated {
        handshake: Box<Handshake>,
        login: u64,
        client_build: u16,
    },
    Ready {
        rx: SessionCipher,
        tx: SessionCipher,
        trade_key: Option<Zeroizing<[u8; 32]>>,
        account: AccountState,
        read_only: bool,
        messages: Reassembler,
    },
    Failed,
}

/// A verified account and the complete synchronization payload.
/// Retain the payload when other account, symbol or broker records are needed.
#[derive(Debug)]
pub struct Synchronization {
    /// Verified account record from the synchronization stream.
    pub account: AccountState,
    /// Parsed account, terms, symbol catalog, orders, positions, and routing state.
    pub state: SynchronizedState,
    /// Complete decrypted, decompressed synchronization payload bytes.
    pub payload: Vec<u8>,
}

/// Stateful blocking TCP broker session managing authentication,
/// synchronization, encrypted request framing, and message reassembly.
///
/// Its `Debug` output reports only the lifecycle state and sanitized
/// [`AuthSummary`]; sockets, ciphers, and keys are omitted.
pub struct Session {
    connection: Connection,
    state: State,
    summary: Option<AuthSummary>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = match &self.state {
            State::Connected => "connected",
            State::Authenticated { .. } => "authenticated",
            State::Ready { .. } => "ready",
            State::Failed => "failed",
        };
        f.debug_struct("Session")
            .field("state", &state)
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Return the remote socket address of the underlying TCP connection.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if querying the socket peer address fails.
    pub fn peer_addr(&self) -> Result<std::net::SocketAddr> {
        self.connection.peer_addr()
    }

    /// Open a TCP connection to `address` in the connected (unauthenticated) state.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if address resolution or connecting fails.
    pub fn connect(address: impl ToSocketAddrs) -> Result<Self> {
        Ok(Self {
            connection: Connection::connect(address)?,
            state: State::Connected,
            summary: None,
        })
    }

    /// Accept the password challenge. Account synchronization is a separate step.
    /// A failed attempt consumes the connection; reconnect before trying again.
    ///
    /// Returns the server build number reported in the authentication reply.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if the session is not newly connected, if OS
    /// entropy is unavailable, on transport or framing errors, if authentication
    /// is rejected, or if certificate authentication is required.
    pub fn authenticate(&mut self, login: u64, password: &str, client_build: u16) -> Result<i16> {
        if !matches!(self.state, State::Connected) {
            return Err(ProtocolError::new(
                "authentication requires a new connection",
            ));
        }
        self.state = State::Failed;
        let mut handshake = Handshake::new(login, password, client_build);
        let sequence = self.connection.next_sequence();
        let hello = handshake.hello(
            random_bytes::<1>()?[0],
            u32::from_le_bytes(random_bytes()?),
            sequence,
        )?;
        self.connection.send(&hello)?;
        handshake.on_challenge(&self.connection.startup_reply(command::HELLO, sequence)?)?;
        let sequence = self.connection.next_sequence();
        let auth = handshake.auth(
            &random_bytes()?,
            u16::from_le_bytes(random_bytes()?),
            None,
            sequence,
        )?;
        self.connection.send(&auth)?;
        let reply = self.connection.startup_reply(command::AUTH, sequence)?;
        self.summary = Some(parse_auth_result(&reply)?.summary());
        handshake.on_auth_result(&reply)?;
        if handshake.phase() != Phase::SessionKeysReady {
            return Err(ProtocolError::new(
                "account requires certificate authentication; socket enrollment is not implemented",
            ));
        }
        let build = handshake
            .server_build()
            .ok_or_else(|| ProtocolError::new("missing server build"))?;
        self.state = State::Authenticated {
            handshake: Box::new(handshake),
            login,
            client_build,
        };
        Ok(build)
    }

    /// Sanitized [`AuthSummary`] from the last authentication reply, if received.
    pub fn auth_summary(&self) -> Option<AuthSummary> {
        self.summary.clone()
    }

    /// Compute both challenge answers and validate synchronization and account identity.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if not authenticated, if `profile` rejects
    /// the login or build, if challenge calculation fails, on transport,
    /// decompression, or message-size errors, or if the synchronized account
    /// login does not match.
    pub fn synchronize(&mut self, profile: &LoginProfile) -> Result<Synchronization> {
        let State::Authenticated {
            handshake,
            client_build,
            login,
        } = &self.state
        else {
            return Err(ProtocolError::new(
                "synchronization requires password authentication",
            ));
        };
        profile.account_mode(*login)?;
        let result = handshake
            .authentication_result()
            .ok_or_else(|| ProtocolError::new("missing authentication result"))?;
        let (answer28, answer35) = profile.answers(*client_build, result)?;
        let values = handshake.login_values(answer28, answer35)?;
        let record_build = result.secondary_build;
        let State::Authenticated {
            mut handshake,
            login,
            ..
        } = std::mem::replace(&mut self.state, State::Failed)
        else {
            unreachable!()
        };
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ProtocolError::new("system clock is before the Unix epoch"))?
            .as_secs() as i64;
        let sequence = self.connection.next_sequence();
        self.connection.send(&handshake.sync(
            seconds,
            &values,
            Some(profile.environment()),
            sequence,
        )?)?;
        let mut rx = SessionCipher::new(
            handshake
                .session_key()
                .ok_or_else(|| ProtocolError::new("missing session key"))?,
        )?;
        // Waits while the broker is still sending; see `frame_while_sending`.
        let limit = Instant::now() + SYNC_LIMIT;
        let mut payload = Vec::new();
        loop {
            let mut frame = self.connection.frame_while_sending(IO_TIMEOUT, limit)?;
            if frame.command == command::PING && frame.payload.is_empty() {
                continue;
            }
            if frame.command != command::ACCOUNT_STATE || frame.sequence != sequence {
                return Err(ProtocolError::new(
                    "unexpected frame during account synchronization",
                ));
            }
            let is_final = frame.is_final();
            rx.decrypt_in_place(&mut frame.payload);
            let bytes = if frame.is_compressed() {
                decompress_payload(&frame.payload, MAX_MESSAGE - payload.len())?
            } else {
                frame.payload
            };
            if bytes.len() > MAX_MESSAGE - payload.len() {
                return Err(ProtocolError::new("synchronization exceeds message limit"));
            }
            payload.extend_from_slice(&bytes);
            if is_final {
                break;
            }
        }
        let state = parse_synchronized_state(&payload, record_build)?;
        let account = state.account;
        if account.login != login {
            return Err(ProtocolError::new(
                "synchronized account does not match requested login",
            ));
        }
        self.state = State::Ready {
            rx,
            tx: handshake.take_send_cipher()?,
            trade_key: handshake.trade_key().copied().map(Zeroizing::new),
            account,
            read_only: account.is_read_only() || profile.read_only(login)?,
            messages: Reassembler::default(),
        };
        Ok(Synchronization {
            account,
            state,
            payload,
        })
    }

    /// The latest verified account record received by this session.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if called before [`Session::synchronize`] succeeds.
    pub fn account(&self) -> Result<AccountState> {
        match self.state {
            State::Ready { account, .. } => Ok(account),
            _ => Err(ProtocolError::new(
                "account is unavailable before successful synchronization",
            )),
        }
    }

    /// Whether broker permissions or the enrolled profile prohibit mutations.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if called before [`Session::synchronize`] succeeds.
    pub fn is_read_only(&self) -> Result<bool> {
        match self.state {
            State::Ready { read_only, .. } => Ok(read_only),
            _ => Err(ProtocolError::new(
                "synchronize before reading session permissions",
            )),
        }
    }

    /// Send a session request. A write failure consumes the connection because
    /// a partial write leaves both cipher position and broker effects uncertain.
    ///
    /// Returns the assigned frame sequence number.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if not synchronized, if `payload` exceeds
    /// the frame payload limit, if `command` is disallowed in a read-only
    /// session, or on a socket write error.
    pub fn send_request(&mut self, command: u8, payload: &[u8]) -> Result<u16> {
        self.send_encoded(command, payload, FINAL)
    }

    fn send_encoded(&mut self, command: u8, payload: &[u8], flags: u16) -> Result<u16> {
        if payload.len() > broker_wire_codec::frame::MAX_PAYLOAD {
            return Err(ProtocolError::new("request exceeds frame limit"));
        }
        let State::Ready { tx, read_only, .. } = &mut self.state else {
            return Err(ProtocolError::new(
                "synchronize before sending session requests",
            ));
        };
        if *read_only
            && !matches!(
                command,
                command::PING
                    | command::TRADE_HISTORY
                    | command::QUOTE_HISTORY
                    | command::SYMBOLS
                    | 106
            )
        {
            return Err(ProtocolError::new(
                "command is not allowed in a read-only session",
            ));
        }
        let sequence = self.connection.next_sequence();
        let frame = Frame::new(command, sequence, flags, tx.encrypt(payload));
        if let Err(error) = self.connection.send(&frame) {
            self.state = State::Failed;
            return Err(error);
        }
        Ok(sequence)
    }

    /// The returned sequence acknowledges transmission only. Detailed results
    /// must be correlated through the echoed request ID in command 55/35.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if not synchronized, if the session is
    /// read-only, if no trade signing key is available, or if signing,
    /// compression, or socket transmission fails.
    pub fn send_trade(&mut self, record: &[u8]) -> Result<u16> {
        let State::Ready {
            trade_key,
            read_only,
            ..
        } = &self.state
        else {
            return Err(ProtocolError::new("synchronize before trading"));
        };
        if *read_only {
            return Err(ProtocolError::new("account is read-only"));
        }
        let key = trade_key
            .as_ref()
            .ok_or_else(|| ProtocolError::new("no trade signing key"))?;
        let body = broker_wire_codec::trade::make_signed_trade_payload(record, key)?;
        let payload = broker_wire_codec::compression::make_compressed_payload(&body)?;
        self.send_encoded(
            command::TRADE_REQUEST,
            &payload,
            FINAL | broker_wire_codec::frame::COMPRESSED,
        )
    }

    /// Subscribe to live quotes for the given broker `symbol_ids`, returning
    /// the request sequence number.
    ///
    /// # Errors
    ///
    /// Same as [`Session::send_request`].
    pub fn subscribe(&mut self, symbol_ids: &[i32]) -> Result<u16> {
        self.send_request(
            command::SYMBOLS,
            &broker_wire_codec::subscription::make_subscription_payload(symbol_ids),
        )
    }

    /// Receive complete messages while preserving the cipher position between calls.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if not synchronized, if
    /// [`connection::IO_TIMEOUT`] elapses without a complete message, or on
    /// transport, decompression, reassembly, or account-update errors.
    pub fn next_message(&mut self) -> Result<Message> {
        self.poll_message(IO_TIMEOUT)?
            .ok_or_else(|| ProtocolError::new("receive deadline exceeded"))
    }

    /// Idle timeouts preserve ciphers and partial frames; malformed data or a
    /// disconnected socket consumes the session.
    ///
    /// # Errors
    ///
    /// Returns a [`ProtocolError`] if not synchronized, or on socket disconnect,
    /// I/O error, decompression or reassembly failure, or a mismatched account
    /// update.
    pub fn poll_message(&mut self, timeout: Duration) -> Result<Option<Message>> {
        if !matches!(self.state, State::Ready { .. }) {
            return Err(ProtocolError::new(
                "synchronize before receiving session messages",
            ));
        }
        let State::Ready {
            mut rx,
            tx,
            trade_key,
            mut account,
            mut read_only,
            mut messages,
        } = std::mem::replace(&mut self.state, State::Failed)
        else {
            unreachable!()
        };
        let deadline = Instant::now() + timeout;
        loop {
            let Some(mut frame) = self.connection.poll_frame(deadline)? else {
                self.state = State::Ready {
                    rx,
                    tx,
                    trade_key,
                    account,
                    read_only,
                    messages,
                };
                return Ok(None);
            };
            rx.decrypt_in_place(&mut frame.payload);
            let bytes = if frame.is_compressed() {
                decompress_payload(&frame.payload, MAX_MESSAGE)?
            } else {
                std::mem::take(&mut frame.payload)
            };
            if let Some(message) = messages.push_owned(&frame, bytes)? {
                if message.command == 55 && message.payload.first() == Some(&19) {
                    let updates =
                        broker_wire_codec::account::parse_account_update_19(&message.payload)?;
                    if updates.iter().any(|update| update.login != account.login) {
                        return Err(ProtocolError::new(
                            "account update does not match authenticated login",
                        ));
                    }
                    for update in updates {
                        read_only |= update.is_read_only();
                        account = update;
                    }
                }
                self.state = State::Ready {
                    rx,
                    tx,
                    trade_key,
                    account,
                    read_only,
                    messages,
                };
                return Ok(Some(message));
            }
        }
    }
}

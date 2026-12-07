//! Browser-callable `wasm-bindgen` codecs for an MT5-compatible web gateway.
//!
//! Socket ownership and transport lifecycle stay with the caller.

use wasm_bindgen::prelude::*;

/// `wasm-bindgen` wrapper around [`crate::browser_specs::SpecRead`] for
/// [`CMD_SYMBOL_INFO`](crate::protocol::CMD_SYMBOL_INFO) requests and responses.
#[wasm_bindgen]
#[derive(Debug)]
pub struct WebTermSpecRead {
    read: crate::browser_specs::SpecRead,
}

#[wasm_bindgen]
impl WebTermSpecRead {
    /// Creates a specification reader bound to the selected symbol names from a
    /// compressed [`CMD_SYMBOLS`](crate::protocol::CMD_SYMBOLS) catalog.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::browser_specs::SpecRead::new`]
    /// rejects the catalog or symbol selection.
    #[wasm_bindgen(constructor)]
    pub fn new(catalog: &[u8], names_json: &str) -> Result<Self, JsValue> {
        crate::browser_specs::SpecRead::new(catalog, names_json)
            .map(|read| Self { read })
            .map_err(|error| JsValue::from_str(&error))
    }
    /// Builds the [`CMD_SYMBOL_INFO`](crate::protocol::CMD_SYMBOL_INFO) request body
    /// for the selected symbols.
    pub fn request(&self) -> Vec<u8> {
        self.read.request()
    }
    /// Validates a [`CMD_SYMBOL_INFO`](crate::protocol::CMD_SYMBOL_INFO) response body
    /// and serializes the decoded specifications as compact JSON.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::browser_specs::SpecRead::json`] fails.
    pub fn specs_json(&self, body: &[u8]) -> Result<String, JsValue> {
        self.read
            .json(body)
            .map_err(|error| JsValue::from_str(&error))
    }
}

/// Builds a [`CMD_RATES`](crate::protocol::CMD_RATES) candle request payload via
/// [`crate::browser_history::request`].
///
/// # Errors
///
/// Returns a `JsValue` error string if symbol, timeframe, or interval validation fails.
#[wasm_bindgen]
pub fn webterm_candle_request(
    symbol: &str,
    timeframe: &str,
    from: i32,
    to: i32,
) -> Result<Vec<u8>, JsValue> {
    crate::browser_history::request(symbol, timeframe, from, to)
        .map_err(|error| JsValue::from_str(&error))
}

/// Decodes a [`CMD_RATES`](crate::protocol::CMD_RATES) candle response body into
/// compact JSON via [`crate::browser_history::history_json`].
///
/// # Errors
///
/// Returns a `JsValue` error string if validation, decoding, or JSON serialization fails.
#[wasm_bindgen]
pub fn webterm_candle_history_json(
    body: &[u8],
    symbol: &str,
    timeframe: &str,
) -> Result<String, JsValue> {
    crate::browser_history::history_json(body, symbol, timeframe)
        .map_err(|error| JsValue::from_str(&error))
}

/// `wasm-bindgen` wrapper around [`crate::browser_quotes::QuoteDecoder`] for
/// decoding quote and tick-statistics packets.
#[wasm_bindgen]
#[derive(Debug)]
pub struct WebTermReadDecoder {
    decoder: crate::browser_quotes::QuoteDecoder,
}
#[wasm_bindgen]
impl WebTermReadDecoder {
    /// Builds a quote decoder indexed by symbol id from a compressed symbol catalog frame.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::browser_quotes::QuoteDecoder::new`]
    /// rejects `catalog`.
    #[wasm_bindgen(constructor)]
    pub fn new(catalog: &[u8]) -> Result<Self, JsValue> {
        crate::browser_quotes::QuoteDecoder::new(catalog)
            .map(|decoder| Self { decoder })
            .map_err(|error| JsValue::from_str(&error))
    }
    /// Decodes a [`CMD_QUOTES`](crate::protocol::CMD_QUOTES) or
    /// [`CMD_TICK_STATS`](crate::protocol::CMD_TICK_STATS) packet into compact JSON.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::browser_quotes::QuoteDecoder::json`] fails.
    pub fn quotes_json(&self, body: &[u8], command: u16) -> Result<String, JsValue> {
        self.decoder
            .json(body, command)
            .map_err(|error| JsValue::from_str(&error))
    }
}

/// Decompresses and decodes a [`CMD_SYMBOLS`](crate::protocol::CMD_SYMBOLS) catalog
/// response into compact JSON via [`crate::browser_catalog::catalog_json`].
///
/// # Errors
///
/// Returns a `JsValue` error string if decompression, validation, or JSON serialization fails.
#[wasm_bindgen]
pub fn webterm_symbol_catalog_json(body: &[u8]) -> Result<String, JsValue> {
    crate::browser_catalog::catalog_json(body).map_err(|error| JsValue::from_str(&error))
}

/// Decodes a [`CMD_POSITIONS`](crate::protocol::CMD_POSITIONS) login snapshot into
/// compact JSON via [`crate::browser_book::login_book_json`].
///
/// # Errors
///
/// Returns a `JsValue` error string if validation, decoding, or JSON serialization fails.
#[wasm_bindgen]
pub fn webterm_login_book_json(body: &[u8]) -> Result<String, JsValue> {
    crate::browser_book::login_book_json(body).map_err(|error| JsValue::from_str(&error))
}

/// Decodes a [`CMD_ACCOUNT`](crate::protocol::CMD_ACCOUNT) response body into
/// compact JSON via [`crate::browser_reads::account_read_json`].
///
/// # Errors
///
/// Returns a `JsValue` error string if validation, decoding, or JSON serialization fails.
#[wasm_bindgen]
pub fn webterm_account_read_json(
    body: &[u8],
    login: &str,
    server: &str,
) -> Result<String, JsValue> {
    crate::browser_reads::account_read_json(body, login, server)
        .map_err(|error| JsValue::from_str(&error))
}

/// Encrypts `plaintext` with AES-256-CBC using `key` via [`crate::crypto::aes_encrypt`].
///
/// # Errors
///
/// Returns a `JsValue` error string if `key` is not 32 bytes or encryption fails.
#[wasm_bindgen]
pub fn webterm_encrypt(key: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, JsValue> {
    crate::crypto::aes_encrypt(key, plaintext).map_err(|error| JsValue::from_str(&error))
}

/// Decrypts an AES-256-CBC `ciphertext` using `key` via [`crate::crypto::aes_decrypt`].
///
/// # Errors
///
/// Returns a `JsValue` error string if `key` is not 32 bytes, `ciphertext` is
/// malformed, or padding validation fails.
#[wasm_bindgen]
pub fn webterm_decrypt(key: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, JsValue> {
    crate::crypto::aes_decrypt(key, ciphertext).map_err(|error| JsValue::from_str(&error))
}

/// Builds an unencrypted command buffer with header and payload via [`crate::protocol::build_command`].
#[wasm_bindgen]
pub fn webterm_command(command: u16, payload: &[u8]) -> Vec<u8> {
    crate::protocol::build_command(command, payload)
}

/// Wraps an encrypted payload in the 8-byte wire frame header via [`crate::protocol::pack_wire`].
#[wasm_bindgen]
pub fn webterm_wire(encrypted: &[u8]) -> Vec<u8> {
    crate::protocol::pack_wire(encrypted)
}

/// Validates numeric trade parameters and builds an [`OP_SIZE`](crate::protocol::OP_SIZE)-byte
/// trade operation record via [`crate::protocol::pack_op`].
///
/// Non-finite or negative `trade_order` and `trade_position` values default to `0`.
///
/// # Errors
///
/// Returns a `JsValue` error string if `volume_lots` is negative or non-finite,
/// or if `price`, `sl`, or `tp` is non-finite.
#[wasm_bindgen]
pub fn webterm_trade_op(
    symbol: &str,
    action_id: u32,
    trade_action: u32,
    volume_lots: f64,
    digits: u32,
    trade_type: u32,
    price: f64,
    sl: f64,
    tp: f64,
    trade_order: f64,
    type_filling: u32,
    comment: &str,
    trade_position: f64,
    price_trigger: f64,
    price_deviation: u32,
) -> Result<Vec<u8>, JsValue> {
    if !volume_lots.is_finite()
        || volume_lots < 0.0
        || !price.is_finite()
        || !sl.is_finite()
        || !tp.is_finite()
    {
        return Err(js_error("non-finite trade parameters".into()));
    }
    let order = if trade_order.is_finite() && trade_order >= 0.0 {
        trade_order as u64
    } else {
        0
    };
    let pos = if trade_position.is_finite() && trade_position >= 0.0 {
        trade_position as u64
    } else {
        0
    };
    Ok(crate::protocol::pack_op(
        symbol,
        action_id,
        trade_action,
        volume_lots,
        digits,
        trade_type,
        price,
        sl,
        tp,
        order,
        type_filling,
        comment,
        pos,
        price_trigger,
        price_deviation,
    ))
}

/// Builds a [`LOGIN_SIZE`](crate::protocol::LOGIN_SIZE)-byte login payload via
/// [`crate::protocol::pack_login`], zeroizing the Rust copy of `password` on drop.
#[wasm_bindgen]
pub fn webterm_login(login: u64, password: String, server: &str) -> Vec<u8> {
    let password = zeroize::Zeroizing::new(password);
    crate::protocol::pack_login(login, &password, server)
}

/// `wasm-bindgen` wrapper exposing a decoded gateway response or push [`Frame`](crate::protocol::Frame).
#[wasm_bindgen]
#[derive(Debug)]
pub struct WebTermFrame {
    frame: crate::protocol::Frame,
}

#[wasm_bindgen]
impl WebTermFrame {
    /// Returns the frame's command identifier.
    #[wasm_bindgen(getter)]
    pub fn command(&self) -> u16 {
        self.frame.cmd_id
    }

    /// Returns the gateway result code (`0` indicates success).
    #[wasm_bindgen(getter)]
    pub fn code(&self) -> u8 {
        self.frame.res_code
    }

    /// Returns a copy of the command-specific frame body.
    #[wasm_bindgen(getter)]
    pub fn body(&self) -> Vec<u8> {
        self.frame.body.clone()
    }
}

/// `wasm-bindgen` wrapper around [`crate::wire_session::WireSession`] for
/// sans-IO authentication, login, and encrypted frame coding.
#[wasm_bindgen]
pub struct WebTermSession {
    session: crate::wire_session::WireSession,
}

impl std::fmt::Debug for WebTermSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebTermSession").finish_non_exhaustive()
    }
}

fn js_error(error: String) -> JsValue {
    JsValue::from_str(&error)
}

/// `wasm-bindgen` wrapper around [`crate::browser_live_book::LiveBook`] for
/// mirroring login snapshots and [`CMD_TRADE_UPDATES`](crate::protocol::CMD_TRADE_UPDATES) pushes.
#[wasm_bindgen]
#[derive(Debug)]
pub struct WebTermLiveBook {
    book: crate::browser_live_book::LiveBook,
}

#[wasm_bindgen]
impl WebTermLiveBook {
    /// Creates a new unseeded live book mirror.
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            book: crate::browser_live_book::LiveBook::default(),
        }
    }
    /// Seeds the mirror once from a [`CMD_POSITIONS`](crate::protocol::CMD_POSITIONS) login snapshot.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::browser_live_book::LiveBook::seed`] fails.
    pub fn seed(&mut self, body: &[u8]) -> Result<(), JsValue> {
        self.book.seed(body).map_err(js_error)
    }
    /// Applies or queues a [`CMD_TRADE_UPDATES`](crate::protocol::CMD_TRADE_UPDATES) push packet.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::browser_live_book::LiveBook::push`] fails.
    pub fn push(&mut self, body: &[u8]) -> Result<(), JsValue> {
        self.book.push(body).map_err(js_error)
    }
    /// Serializes the current mirror view as compact JSON.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::browser_live_book::LiveBook::json`] fails.
    pub fn book_json(&self) -> Result<String, JsValue> {
        self.book.json().map_err(js_error)
    }
    /// Permanently closes the mirror and drops its state.
    pub fn close(&mut self) {
        self.book.close();
    }
}

#[wasm_bindgen]
impl WebTermSession {
    /// Creates a new unauthenticated session in its initial state.
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            session: crate::wire_session::WireSession::default(),
        }
    }

    /// Builds the initial [`CMD_AUTH`](crate::protocol::CMD_AUTH) wire frame.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::wire_session::WireSession::auth_request`] fails.
    pub fn auth_request(&mut self) -> Result<Vec<u8>, JsValue> {
        self.session.auth_request().map_err(js_error)
    }

    /// Consumes the gateway's [`CMD_AUTH`](crate::protocol::CMD_AUTH) reply and stores the session key.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::wire_session::WireSession::accept_auth`] fails.
    pub fn accept_auth(&mut self, raw: &[u8]) -> Result<(), JsValue> {
        self.session.accept_auth(raw).map_err(js_error)
    }

    /// Builds the encrypted [`CMD_LOGIN`](crate::protocol::CMD_LOGIN) wire frame,
    /// zeroizing the Rust copy of `password` on drop.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::wire_session::WireSession::login_request`] fails.
    pub fn login_request(
        &mut self,
        login: &str,
        password: String,
        server: &str,
    ) -> Result<Vec<u8>, JsValue> {
        let password = zeroize::Zeroizing::new(password);
        self.session
            .login_request(login, &password, server)
            .map_err(js_error)
    }

    /// Consumes the gateway's [`CMD_LOGIN`](crate::protocol::CMD_LOGIN) reply and marks the session ready.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::wire_session::WireSession::accept_login`] fails.
    pub fn accept_login(&mut self, raw: &[u8]) -> Result<(), JsValue> {
        self.session.accept_login(raw).map_err(js_error)
    }

    /// Decrypts and parses one incoming wire frame from an active session.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::wire_session::WireSession::decode`] fails.
    pub fn decode(&mut self, raw: &[u8]) -> Result<WebTermFrame, JsValue> {
        self.session
            .decode(raw)
            .map(|frame| WebTermFrame { frame })
            .map_err(js_error)
    }

    /// Encrypts and frames a supported read command for an active session.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::wire_session::WireSession::encode_read`] fails.
    pub fn encode_read(&self, command: u16, body: &[u8]) -> Result<Vec<u8>, JsValue> {
        self.session.encode_read(command, body).map_err(js_error)
    }

    /// Encrypts and frames an [`OP_SIZE`](crate::protocol::OP_SIZE)-byte
    /// [`CMD_TRADE`](crate::protocol::CMD_TRADE) payload for an active session.
    ///
    /// # Errors
    ///
    /// Returns a `JsValue` error string if [`crate::wire_session::WireSession::encode_trade`] fails.
    pub fn encode_trade(&self, body: &[u8]) -> Result<Vec<u8>, JsValue> {
        self.session.encode_trade(body).map_err(js_error)
    }

    /// Closes the session and drops its session key material.
    pub fn close(&mut self) {
        self.session.close();
    }
}

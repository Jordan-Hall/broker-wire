//! Browser-callable codecs. Socket ownership and session state stay with the caller.

use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct WebTermSpecRead {
    read: crate::browser_specs::SpecRead,
}

#[wasm_bindgen]
impl WebTermSpecRead {
    #[wasm_bindgen(constructor)]
    pub fn new(catalog: &[u8], names_json: &str) -> Result<Self, JsValue> {
        crate::browser_specs::SpecRead::new(catalog, names_json)
            .map(|read| Self { read })
            .map_err(|error| JsValue::from_str(&error))
    }
    pub fn request(&self) -> Vec<u8> {
        self.read.request()
    }
    pub fn specs_json(&self, body: &[u8]) -> Result<String, JsValue> {
        self.read
            .json(body)
            .map_err(|error| JsValue::from_str(&error))
    }
}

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

#[wasm_bindgen]
pub fn webterm_candle_history_json(
    body: &[u8],
    symbol: &str,
    timeframe: &str,
) -> Result<String, JsValue> {
    crate::browser_history::history_json(body, symbol, timeframe)
        .map_err(|error| JsValue::from_str(&error))
}

#[wasm_bindgen]
pub struct WebTermReadDecoder {
    decoder: crate::browser_quotes::QuoteDecoder,
}
#[wasm_bindgen]
impl WebTermReadDecoder {
    #[wasm_bindgen(constructor)]
    pub fn new(catalog: &[u8]) -> Result<Self, JsValue> {
        crate::browser_quotes::QuoteDecoder::new(catalog)
            .map(|decoder| Self { decoder })
            .map_err(|error| JsValue::from_str(&error))
    }
    pub fn quotes_json(&self, body: &[u8], command: u16) -> Result<String, JsValue> {
        self.decoder
            .json(body, command)
            .map_err(|error| JsValue::from_str(&error))
    }
}

#[wasm_bindgen]
pub fn webterm_symbol_catalog_json(body: &[u8]) -> Result<String, JsValue> {
    crate::browser_catalog::catalog_json(body).map_err(|error| JsValue::from_str(&error))
}

#[wasm_bindgen]
pub fn webterm_login_book_json(body: &[u8]) -> Result<String, JsValue> {
    crate::browser_book::login_book_json(body).map_err(|error| JsValue::from_str(&error))
}

#[wasm_bindgen]
pub fn webterm_account_read_json(
    body: &[u8],
    login: &str,
    server: &str,
) -> Result<String, JsValue> {
    crate::browser_reads::account_read_json(body, login, server)
        .map_err(|error| JsValue::from_str(&error))
}

#[wasm_bindgen]
pub fn webterm_encrypt(key: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, JsValue> {
    crate::crypto::aes_encrypt(key, plaintext).map_err(|error| JsValue::from_str(&error))
}

#[wasm_bindgen]
pub fn webterm_decrypt(key: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, JsValue> {
    crate::crypto::aes_decrypt(key, ciphertext).map_err(|error| JsValue::from_str(&error))
}

#[wasm_bindgen]
pub fn webterm_command(command: u16, payload: &[u8]) -> Vec<u8> {
    crate::protocol::build_command(command, payload)
}

#[wasm_bindgen]
pub fn webterm_wire(encrypted: &[u8]) -> Vec<u8> {
    crate::protocol::pack_wire(encrypted)
}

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

#[wasm_bindgen]
pub fn webterm_login(login: u64, password: String, server: &str) -> Vec<u8> {
    let password = zeroize::Zeroizing::new(password);
    crate::protocol::pack_login(login, &password, server)
}

#[wasm_bindgen]
pub struct WebTermFrame {
    frame: crate::protocol::Frame,
}

#[wasm_bindgen]
impl WebTermFrame {
    #[wasm_bindgen(getter)]
    pub fn command(&self) -> u16 {
        self.frame.cmd_id
    }

    #[wasm_bindgen(getter)]
    pub fn code(&self) -> u8 {
        self.frame.res_code
    }

    #[wasm_bindgen(getter)]
    pub fn body(&self) -> Vec<u8> {
        self.frame.body.clone()
    }
}

#[wasm_bindgen]
pub struct WebTermSession {
    session: crate::wire_session::WireSession,
}

fn js_error(error: String) -> JsValue {
    JsValue::from_str(&error)
}

#[wasm_bindgen]
pub struct WebTermLiveBook {
    book: crate::browser_live_book::LiveBook,
}

#[wasm_bindgen]
impl WebTermLiveBook {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            book: crate::browser_live_book::LiveBook::default(),
        }
    }
    pub fn seed(&mut self, body: &[u8]) -> Result<(), JsValue> {
        self.book.seed(body).map_err(js_error)
    }
    pub fn push(&mut self, body: &[u8]) -> Result<(), JsValue> {
        self.book.push(body).map_err(js_error)
    }
    pub fn book_json(&self) -> Result<String, JsValue> {
        self.book.json().map_err(js_error)
    }
    pub fn close(&mut self) {
        self.book.close();
    }
}

#[wasm_bindgen]
impl WebTermSession {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            session: crate::wire_session::WireSession::default(),
        }
    }

    pub fn auth_request(&mut self) -> Result<Vec<u8>, JsValue> {
        self.session.auth_request().map_err(js_error)
    }

    pub fn accept_auth(&mut self, raw: &[u8]) -> Result<(), JsValue> {
        self.session.accept_auth(raw).map_err(js_error)
    }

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

    pub fn accept_login(&mut self, raw: &[u8]) -> Result<(), JsValue> {
        self.session.accept_login(raw).map_err(js_error)
    }

    pub fn decode(&mut self, raw: &[u8]) -> Result<WebTermFrame, JsValue> {
        self.session
            .decode(raw)
            .map(|frame| WebTermFrame { frame })
            .map_err(js_error)
    }

    pub fn encode_read(&self, command: u16, body: &[u8]) -> Result<Vec<u8>, JsValue> {
        self.session.encode_read(command, body).map_err(js_error)
    }

    pub fn encode_trade(&self, body: &[u8]) -> Result<Vec<u8>, JsValue> {
        self.session.encode_trade(body).map_err(js_error)
    }

    pub fn close(&mut self) {
        self.session.close();
    }
}

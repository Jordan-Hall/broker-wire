//! Browser-callable framing using the native codec's existing wire format.

use std::collections::VecDeque;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn native_quote_observations_json(body: &[u8], command: u8) -> Result<String, JsValue> {
    crate::browser_quotes::quote_observations_json(body, command)
        .map_err(|error| JsValue::from_str(&error.to_string()))
}

#[wasm_bindgen]
pub fn native_bar_history_json(body: &[u8], symbol: &str) -> Result<String, JsValue> {
    crate::browser_history::history_json(body, symbol)
        .map_err(|error| JsValue::from_str(&error.to_string()))
}

#[wasm_bindgen]
pub fn native_bar_month_request(
    symbol: &str,
    year: i32,
    month: i32,
    day: i32,
) -> Result<Vec<u8>, JsValue> {
    crate::browser_history::valid_symbol(symbol)
        .and_then(|_| crate::subscription::bar_month_request(symbol, year, month, day))
        .map_err(|error| JsValue::from_str(&error.to_string()))
}

#[wasm_bindgen]
pub fn native_frame(
    command: u8,
    sequence: u16,
    flags: u16,
    payload: &[u8],
) -> Result<Vec<u8>, JsValue> {
    if payload.len() > crate::frame::MAX_PAYLOAD {
        return Err(JsValue::from_str("native frame exceeds maximum payload"));
    }
    Ok(crate::frame::Frame::new(command, sequence, flags, payload.to_vec()).pack())
}

#[derive(Debug)]
#[wasm_bindgen]
pub struct NativePacket {
    frame: crate::frame::Frame,
}

#[wasm_bindgen]
impl NativePacket {
    #[wasm_bindgen(getter)]
    pub fn command(&self) -> u8 {
        self.frame.command
    }

    #[wasm_bindgen(getter)]
    pub fn sequence(&self) -> u16 {
        self.frame.sequence
    }

    #[wasm_bindgen(getter)]
    pub fn flags(&self) -> u16 {
        self.frame.flags
    }

    #[wasm_bindgen(getter)]
    pub fn body(&self) -> Vec<u8> {
        self.frame.payload.clone()
    }
}

#[derive(Debug)]
enum DecoderState {
    Open {
        parser: crate::frame::FrameParser,
        pending: VecDeque<crate::frame::Frame>,
    },
    Closed,
}

#[derive(Debug)]
#[wasm_bindgen]
pub struct NativeFrameDecoder {
    state: DecoderState,
}

#[wasm_bindgen]
impl NativeFrameDecoder {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            state: DecoderState::Open {
                parser: crate::frame::FrameParser::default(),
                pending: VecDeque::new(),
            },
        }
    }

    pub fn feed(&mut self, raw: &[u8]) -> Result<u32, JsValue> {
        // TCP chunks are processed in bounded batches and drained before the next
        // read. A peer cannot accumulate an unlimited queue of tiny packets.
        let result = (|| {
            let DecoderState::Open { parser, pending } = &mut self.state else {
                return Err("native frame decoder is closed".to_string());
            };
            if raw.len() > 65_536 {
                return Err("native TCP chunk exceeds 64 KiB".to_string());
            }
            let frames = parser.feed(raw).map_err(|error| error.to_string())?;
            if pending.len() + frames.len() > 128 {
                return Err("native packet queue exceeds 128 frames".to_string());
            }
            pending.extend(frames);
            Ok(pending.len() as u32)
        })();
        if result.is_err() {
            self.close();
        }
        result.map_err(|error| JsValue::from_str(&error))
    }

    pub fn next(&mut self) -> Option<NativePacket> {
        match &mut self.state {
            DecoderState::Open { pending, .. } => {
                pending.pop_front().map(|frame| NativePacket { frame })
            }
            DecoderState::Closed => None,
        }
    }

    pub fn finish(&mut self) -> Result<(), JsValue> {
        let previous = std::mem::replace(&mut self.state, DecoderState::Closed);
        let DecoderState::Open { parser, pending } = previous else {
            return Err(JsValue::from_str("native frame decoder is closed"));
        };
        if !pending.is_empty() {
            return Err(JsValue::from_str(
                "consume native packets before ending the stream",
            ));
        }
        parser
            .finish()
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }

    pub fn close(&mut self) {
        self.state = DecoderState::Closed;
    }
}

#[derive(Debug)]
#[wasm_bindgen]
pub struct NativeReadSession {
    session: crate::read_session::NativeReadSession,
}
#[wasm_bindgen]
impl NativeReadSession {
    #[wasm_bindgen(constructor)]
    pub fn new(
        login: &str,
        password: String,
        profile_json: &str,
    ) -> Result<NativeReadSession, JsValue> {
        {
            let password = zeroize::Zeroizing::new(password);
            crate::read_session::NativeReadSession::new(login, &password, profile_json)
        }
        .map(|session| Self { session })
        .map_err(|error| JsValue::from_str(&error.to_string()))
    }
    #[wasm_bindgen(getter)]
    pub fn phase(&self) -> String {
        self.session.phase().to_string()
    }
    pub fn hello(&mut self, nonce: u8, random: u32) -> Result<Vec<u8>, JsValue> {
        self.session
            .hello(nonce, random)
            .map(|frame| frame.pack())
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }
    pub fn auth(
        &mut self,
        challenge: &[u8],
        nonce: u16,
        otp: Option<String>,
    ) -> Result<Vec<u8>, JsValue> {
        let otp = otp.map(zeroize::Zeroizing::new);
        self.session
            .auth(challenge, nonce, otp.as_ref().map(|value| value.as_str()))
            .map(|frame| frame.pack())
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }
    pub fn sync(&mut self, unix_seconds: f64) -> Result<Vec<u8>, JsValue> {
        if !unix_seconds.is_finite()
            || unix_seconds < 0.0
            || unix_seconds.fract() != 0.0
            || unix_seconds > 9_007_199_254_740_991.0
        {
            self.close();
            return Err(JsValue::from_str("invalid synchronization time"));
        }
        self.session
            .sync(unix_seconds as i64)
            .map(|frame| frame.pack())
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }
    pub fn accept(
        &mut self,
        command: f64,
        sequence: f64,
        flags: f64,
        body: &[u8],
    ) -> Result<Option<NativePacket>, JsValue> {
        if [(command, 255.0), (sequence, 65535.0), (flags, 65535.0)]
            .iter()
            .any(|(value, maximum)| {
                !value.is_finite() || *value < 0.0 || value.fract() != 0.0 || value > maximum
            })
            || body.len() > crate::frame::MAX_PAYLOAD
        {
            self.close();
            return Err(JsValue::from_str("invalid native packet fields"));
        }
        let frame =
            crate::frame::Frame::new(command as u8, sequence as u16, flags as u16, body.to_vec());
        self.session
            .accept(&frame)
            .map(|message| {
                message.map(|message| NativePacket {
                    frame: crate::frame::Frame::new(
                        message.command,
                        message.sequence,
                        crate::frame::FINAL,
                        message.payload,
                    ),
                })
            })
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }
    pub fn read(&mut self, command: u8, body: &[u8]) -> Result<Vec<u8>, JsValue> {
        self.session
            .read(command, body)
            .map(|frame| frame.pack())
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }
    /// One signed trade request frame (command 108) for a JSON trade command.
    /// An error starting "refused <code>: " produced no frame. A frame
    /// must be written at most once; its request ID is spent.
    pub fn trade(
        &mut self,
        request_id: i32,
        command_json: &str,
        bid: f64,
        ask: f64,
    ) -> Result<Vec<u8>, JsValue> {
        self.session
            .trade(request_id, command_json, bid, ask)
            .map(|frame| frame.pack())
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }
    /// Final trade results since the last call: `[{request_id, status, order,
    /// deal, volume_units, price, comment}]`, tickets as decimal strings.
    pub fn take_trade_results_json(&mut self) -> String {
        let rows: Vec<serde_json::Value> = self
            .session
            .take_trade_results()
            .into_iter()
            .map(|r| {
                serde_json::json!({
                    "request_id": r.request_id,
                    "status": r.status,
                    "order": r.ticket.to_string(),
                    "deal": r.deal.to_string(),
                    "volume_units": r.volume.to_string(),
                    "price": if r.price.is_finite() { r.price } else { 0.0 },
                    "comment": r.comment,
                })
            })
            .collect();
        serde_json::Value::Array(rows).to_string()
    }
    pub fn initial_snapshot_json(&mut self) -> Result<String, JsValue> {
        self.session
            .initial_snapshot_json()
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }
    pub fn live_book_json(&mut self) -> Result<String, JsValue> {
        self.session
            .live_book_json()
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }
    pub fn quote_prices_json(&mut self) -> Result<String, JsValue> {
        self.session
            .quote_prices_json()
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }
    pub fn account_json(&mut self) -> Result<String, JsValue> {
        match self.session.account_json() {
            Ok(account) => Ok(account),
            Err(error) => {
                self.close();
                Err(JsValue::from_str(&error.to_string()))
            }
        }
    }
    pub fn close(&mut self) {
        self.session.close();
    }
}

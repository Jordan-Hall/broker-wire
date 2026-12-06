//! Async WebSocket retail broker web-terminal client (`wss://host:443/terminal`).
//! Connects directly to the broker web terminal.

pub mod browser_book;
pub mod browser_catalog;
#[cfg(target_arch = "wasm32")]
mod browser_codec;
pub mod browser_history;
pub mod browser_live_book;
pub mod browser_quotes;
pub mod browser_reads;
pub mod browser_specs;
pub mod browser_updates;
#[cfg(not(target_arch = "wasm32"))]
pub mod client;
pub mod crypto;
pub mod parse;
pub mod protocol;
#[cfg(not(target_arch = "wasm32"))]
pub mod search;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;
#[cfg(not(target_arch = "wasm32"))]
mod tls;
pub mod wire_session;

#[cfg(not(target_arch = "wasm32"))]
pub use client::{Client, Error};
pub use parse::{Account, Candle, Deal, Order, Position, Quote, Symbol};
#[cfg(not(target_arch = "wasm32"))]
pub use search::{DirectoryConfig, find_web_terminal, find_web_terminal_with, pick_web_terminal};
#[cfg(not(target_arch = "wasm32"))]
pub use session::{Command, OrderKind, Receipt, Session, SessionError, Side, Snapshot};

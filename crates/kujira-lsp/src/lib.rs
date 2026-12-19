//! kujira の LSP クライアント(枠)。
//!
//! 置き場所の方針: 言語サーバーは別プロセス(stdio)なので WebView ではなく
//! Tauri のバックエンド(Rust)側で動かす。フロントへは診断・ハイライト・補完の
//! 「結果」だけを渡す。
//!
//! - [`transport`]: `Content-Length` フレーミング(実装済み・テストあり)
//! - [`position`]: UTF-8 バイト列 ⇔ UTF-16 列の変換(実装済み・テストあり)
//! - [`client`]: プロセス起動・initialize・didOpen/didChange/didClose(最小限)
//! - [`policy`]: 巨大ファイルでは LSP を使わない判断

pub mod client;
pub mod policy;
pub mod position;
pub mod transport;

pub use client::{LspClient, LspEvent, ServerConfig};
pub use policy::LspPolicy;
pub use position::PositionEncoding;

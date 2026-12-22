//! Memory-frugal core for viewing and editing multi-GB text files (UI-agnostic).
//!
//! The original file is only memory-mapped, line starts are indexed sparsely on a
//! background thread, and edits live in a line-based piece table with undo/redo.
//!
//! ```
//! use kujira_core::{DocOptions, Document};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let path = std::env::temp_dir().join(format!("kujira-doctest-{}.txt", std::process::id()));
//! # std::fs::write(&path, "hello\nworld\n")?;
//! let mut doc = Document::open(&path, DocOptions::default())?;
//! doc.insert(1, 0, "big ")?; // line 1, UTF-8 byte column 0 (both 0-based)
//! assert_eq!(doc.line(1).unwrap().text, "big world");
//! doc.undo();
//! doc.save(&path, doc.default_save_options())?;
//! # assert_eq!(std::fs::read(&path)?, b"hello\nworld\n");
//! # std::fs::remove_file(&path)?;
//! # Ok(())
//! # }
//! ```
//!
//! The opened file must not be truncated or modified by another process while a
//! [`Document`] is alive (it is memory-mapped).
//!
//! # 日本語
//!
//! 巨大テキストを省メモリで編集するためのコア。
//!
//! - 元ファイルは mmap のみ(常駐しない)。行インデックスは別スレッドで構築。
//! - 行インデックスは k 行ごとの行頭オフセット(疎)を塊配列で保持。
//! - 編集は行単位ピーステーブル。追加バッファは追記専用一時ファイル + 末尾キャッシュ。
//! - Undo/Redo は逆コマンド(文書位置 + ピース列)。

// doc(hidden) のモジュールは内部実装(CLI・テスト用に pub)。互換性は保証しない。
#[doc(hidden)]
pub mod codec;
pub mod document;
pub mod encoding;
pub mod save;
#[doc(hidden)]
pub mod scan;
#[doc(hidden)]
pub mod segvec;
pub mod source;
#[doc(hidden)]
pub mod store;
#[doc(hidden)]
pub mod sys;

pub use document::{DocOptions, Document, EditError, Line, Piece, Src, StreamWriter};
pub use encoding::Encoding;
pub use save::{NewlineMode, SaveOptions, SaveReport};
pub use scan::Term;
pub use source::IndexConfig;

/// README のコード例がコンパイルできることを `cargo test` で確かめる。
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

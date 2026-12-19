//! 巨大テキストを省メモリで編集するためのコア。
//!
//! - 元ファイルは mmap のみ(常駐しない)。行インデックスは別スレッドで構築。
//! - 行インデックスは k 行ごとの行頭オフセット(疎)を塊配列で保持。
//! - 編集は行単位ピーステーブル。追加バッファは追記専用一時ファイル + 末尾キャッシュ。
//! - Undo/Redo は逆コマンド(文書位置 + ピース列)。

pub mod codec;
pub mod document;
pub mod encoding;
pub mod save;
pub mod scan;
pub mod segvec;
pub mod source;
pub mod store;
pub mod sys;

pub use document::{DocOptions, Document, EditError, Line, Piece, Src, StreamWriter};
pub use encoding::Encoding;
pub use save::{NewlineMode, SaveOptions, SaveReport};
pub use scan::Term;
pub use source::IndexConfig;

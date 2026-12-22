# kujira-core

Memory-frugal core for viewing and editing multi-GB text files, written in Rust. No UI included.

- The original file is only memory-mapped; line starts are indexed sparsely (every 64 lines) on a background thread.
- Edits go to a line-based piece table with undo/redo. Added text spills to a temporary file.
- UTF-8, UTF-16LE/BE, UTF-32LE/BE, Shift_JIS, EUC-JP and ISO-2022-JP, with BOM and CRLF/CR/LF handling. Saving without edits in the same encoding writes back the original bytes.
- Streaming input (e.g. stdin) that keeps growing at the end of the document.

This is an early 0.x release: the API may change between minor versions. Not related to the Kujira blockchain project or its `kujira` / `kujira-*` crates.

```rust,no_run
use kujira_core::{DocOptions, Document};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut doc = Document::open("big.log", DocOptions::default())?;
    for line in doc.lines(0, 100) {
        println!("{}", line.text);
    }
    doc.insert(0, 0, "hello ")?; // line, UTF-8 byte column (0-based)
    doc.undo();
    doc.save("out.log", doc.default_save_options())?;
    Ok(())
}
```

## CLI

`cargo install kujira-core` installs a small command named `kujira` for inspection and benchmarks.

```text
kujira info FILE
kujira view FILE 1000000 20
adb logcat | kujira tail
```

## Known limitations

- A single huge line without newlines is decoded as a whole.
- The opened file must not be truncated or modified by other processes while it is open (mmap).
- On Windows, overwriting the file that is currently open is not supported.

## 日本語

GB 級のテキストを、ファイルサイズにほぼ依存しないメモリで表示・編集するためのコアです。UI は含みません。
設計・ベンチ結果・サンプルアプリは [GitHub の README](https://github.com/RyujiSamejima/kujira#readme) を参照してください。
ブロックチェーンの Kujira とは無関係です。

## License

MIT

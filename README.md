# kujira — 巨大テキスト省メモリ編集コア(Rust)

crate 名は `kujira-core`(crates.io の `kujira` は別プロジェクトが使用済み)、CLI は `kujira`。

GB 級のファイルを、ファイルサイズにほぼ依存しないメモリで表示・編集するためのコア。
コアは UI を持たない。動作確認用 CLI とベンチ、Tauri のサンプルアプリ 2 種(ログビューア / エディタ)、GPUI 版のサンプル 1 種付き。

## リポジトリ構成(Cargo ワークスペース)

| パス | 中身 |
|---|---|
| `crates/kujira-core` | コア本体(下表)+ CLI `kujira` |
| `crates/kujira-lsp` | LSP クライアント(枠)。Content-Length フレーミング、UTF-8⇔UTF-16 列変換、プロセス起動 + initialize + didOpen/didChange/didClose、巨大ファイルでは使わない判定 |
| `crates/kujira-highlight` | 行状態型ハイライト(枠)。syntect 型の `Highlighter` trait と、k 行ごとのチェックポイント |
| `apps/logview` | サンプル: ログビューア(標準入力対応、末尾追従) |
| `apps/editor` | サンプル: エディタ(IME 確認用) |
| `apps/gpui` | サンプル: エディタ兼ログビューアの GPUI 版(WebView なし) |
| `apps/ui` | 2 つのサンプル共通の薄いフロント(素の HTML/JS、ビルド不要) |

### LSP の置き場所
言語サーバーは別プロセス(stdio)なので、WebView ではなく Tauri のバックエンド(Rust)で動かし、フロントへは結果だけを渡す。
コアの列は行内 UTF-8 バイト位置なので、initialize で `positionEncodings: ["utf-8","utf-16"]` を出し、utf-8 が通ればそのまま、だめなら `position.rs` で変換する。
`didOpen` は全文送信なので、`LspPolicy::max_bytes`(仮置き 16MiB)を超えるファイルでは LSP を使わない。

## サンプルアプリ(Tauri 2)

前提: Rust と、Linux なら WebKitGTK 4.1 の開発パッケージ(`libwebkit2gtk-4.1-dev` など)。Mac は追加の準備は不要(WKWebView)。
フロントはビルド不要の素の HTML/JS なので、npm も `tauri-cli` も要らない(`cargo build` だけ)。

```
cargo build --release -p kujira-logview -p kujira-editor

# ログビューア: 標準入力を末尾に追記しながら表示(既定 10 回/秒で更新通知)
adb logcat | ./target/release/kujira-logview [--enc shift_jis] [--interval-ms 100]
./target/release/kujira-logview some.log          # ファイルも可

# エディタ
./target/release/kujira-editor some.txt
```

設計:
- DOM は見えている行だけ。スクロールは自前(ブラウザの要素高さ上限を超える行数でも動くように)。フロントは `view(first, n)` で表示窓だけを取る。
- ログビューアは、バックエンドの 1 スレッドが行数の変化を見て `grew` イベント(行数つき)を送る。変化がなければ何も送らない。
- エディタの列は JS の文字列単位(UTF-16)でやり取りし、UTF-8 への変換は Rust 側で行う。
- IME: 入力は隠し textarea(キャレット位置に置くので候補ウィンドウもそこに出る)。未確定文字列はフロントだけで行に重ねて描画し、`compositionend` で確定文字列を 1 回だけ `replace` する。`isComposing` / `keyCode 229` の keydown と、`*Composition*` 系の input は無視する。画面下の「IMEログ」に composition/input/keydown の順序を出すので、Mac(WKWebView)での挙動確認に使う。
- 編集・キャレット移動は 1 本の Promise 列で直列化している(連打で順序が入れ替わらないように)。
- 改行を入力すると、その行の改行コード(CRLF ファイルなら CRLF)にそろえる。
- 保存は元と同じエンコーディング・BOM・改行で上書きし、開き直す(Undo 履歴はそこで切れる)。

確認済み(2026-12-19, Linux クラウドコンテナ + Xvfb + WebKitGTK):
- ログビューア: `seq` 10 万行のパイプ表示と末尾追従。
- エディタ: クリック・入力・Enter・Backspace・矢印・Undo・保存(CRLF ファイルへの改行入力で CRLF になる)。
- IME: Chromium(Playwright + CDP の `Input.imeSetComposition`)で、変換中は文書を変えず、確定時に 1 回だけ挿入されることを確認。**Mac の WKWebView + 日本語 IME は未確認**。
- 1000 行/秒の流し込み時の CPU(Xvfb のソフトウェア描画): 本体プロセス 約 3%、WebKit の描画プロセス 約 23%(10 回/秒)。20 回/秒だと 約 5% / 約 43%。何も来ていない時は 0.3% / 0.6%。GPU のある Mac では描画側はもっと軽いはず(推測、未計測)。

未実装: 範囲選択・コピー、検索、ファイルを開くダイアログ、ハイライト・LSP のアプリへの組み込み、巨大 1 行の折返し。

## サンプルアプリ(GPUI 版)

[GPUI](https://github.com/zed-industries/gpui)(Zed の UI フレームワーク、Apache-2.0、crates.io の 0.3.0)で描く、WebView を使わない版。1 つの実行ファイルがエディタとログビューアを兼ねる。

前提: 最新の stable Rust(GPUI は最低バージョンを約束していない)。Mac は Xcode の Metal ツールチェーン。無ければ `--features runtime_shaders`。Linux は `libxkbcommon-x11-dev` `libwayland-dev` `libx11-xcb-dev` など。

```
cargo build --release -p kujira-gpui
./target/release/kujira-gpui some.txt                 # 編集
adb logcat | ./target/release/kujira-gpui             # 末尾追従(読み取り専用)
./target/release/kujira-gpui --ime-log some.txt       # IME から届いた内容を stderr へ
```

設計:
- コアを直接呼ぶ(IPC も JS 側の写しもない)。1 フレームごとに見えている行だけを `Document::lines` で取り出して整形・描画する。
- 描き直すのは入力・スクロール・行数の変化があった時だけ(行数は 100ms ごとに確認)。
- IME には「キャレットのある行」を 1 つの文書として見せる(UTF-16)。未確定文字列は文書に入れず重ねて描き(下線、変換中の文節は太線)、確定時に 1 回だけ `replace` する。変換開始時に選択範囲があれば、先に別の編集として消す。
- 1 行の表示は 8KiB まで(超えた分は省略表示)。コピーは 64MiB まで。
- 範囲選択・コピー・切り取り・貼り付け、ダブルクリックの単語選択、スクロールバーあり。

計測(2026-12-25、Linux クラウドコンテナ + Xvfb、GPU なしのソフトウェア描画):
- RSS: 小さいファイル 173MB、1GB / 879 万行を開いて 173MB、末尾へ飛んで編集後 174MB。
- CPU: 放置時 0.8%、1000 行/秒の流し込みで 17.8%(1 プロセス、10 回/秒の描き直し)。
- 実行ファイルは strip 後 29MB。

確認できていないこと:
- **Mac での起動と、本物の日本語 IME での入力**。IME 処理は GPUI のテスト環境でイベントを直接渡して確認しただけ(`cargo test -p kujira-gpui`)。Linux の仮想画面で ibus / fcitx5 + Mozc も試したが、IME がつながらず確認できなかった。
- Windows(コアの保存処理が未対応)。

未実装: 未保存のまま閉じる時の確認、検索、行番号ジャンプ、ファイルを開くダイアログ、ハイライト・LSP、折返し、連続入力の Undo 結合。

## コアの構成(`crates/kujira-core`)

| ファイル | 役割 |
|---|---|
| `encoding.rs` | 対応エンコーディング(UTF-8/16LE/16BE/32LE/32BE, Shift_JIS, EUC-JP, ISO-2022-JP)、BOM・自動判定 |
| `scan.rs` | 改行スキャナ。3分類(1バイト系 / UTF-16 / UTF-32)+ JIS エスケープ追跡。CRLF/CR/LF。チャンク境界の CR・端数バイト・途中のエスケープは「未確定」として次回に回す |
| `segvec.rs` | 塊配列(既定 65536 要素/塊) |
| `source.rs` | 1つのバイト列と疎な行インデックス(既定 64 行ごとの行頭 u64、上位 8bit に JIS 状態)。元ファイルは別スレッドで構築 |
| `store.rs` | mmap と追記専用一時ファイル(末尾キャッシュ、溢れたら吐き出し、オフセット不変) |
| `document.rs` | 行単位ピーステーブル(元 / 追加 / ストリーム)、編集、Undo/Redo(逆コマンド = 文書行 + ピース列) |
| `save.rs` | 保存(エンコーディング・BOM・改行変換)。同じエンコーディング+改行そのままなら元バイトを直接書き戻す |
| `codec.rs` | デコード/エンコード(encoding_rs、UTF-16/32 書き出しと UTF-32 読みは自前)、改行変換 |
| `bin/kujira.rs` | CLI / ベンチ |

### 設計メモ(合意済み設計からの具体化)
- 追加バッファは内部形式 `[行末種別1B][UTF-8本文]\n` のレコード列。行末種別を別に持つので、CR 行の直後に LF で始まる行を書いても CRLF と誤認しない。
- 文書の最終行は常に「行末なし」。最終行を変える編集は必ず最終行を書き換えるので、この不変条件で足りる。
- stdin は「ストリーム」という3つ目のソース(元エンコーディングのまま追記一時ファイルへ)。最後のピースは「末尾まで開いたピース」で、到着分だけ伸びる。書きかけの最終行は編集不可(`EditError::NotStable`)。
- 索引構築中も表示・編集可能。まだ索引が届いていない行の編集は届くまで待つ。
- 列位置は行内の UTF-8 バイト位置(フロントの UTF-16 位置との変換は今後)。

## CLI

```
cargo build --release -p kujira-core
./target/release/kujira info FILE
./target/release/kujira view FILE 1000000 20
./target/release/kujira edit in.txt -o out.txt --save-enc shift_jis --nl crlf 'ins:0:0:hello\n' undo redo
adb logcat | ./target/release/kujira tail          # 毎秒 CPU%/メモリを stderr へ
./target/release/kujira bench gen /tmp/big.log 1024
./target/release/kujira bench edit /tmp/big.log --n 10000
./target/release/kujira bench loggen --rate 1000 --secs 12 | ./target/release/kujira tail
```

## テスト(`cargo test`)
- 塊サイズ 1〜3、チェックポイント間隔 1〜3、読込チャンク 1/2/3/5/7 バイトで全エンコーディング×BOM有無を総当たりし、素朴な参照実装と全行一致 + 無編集保存のバイト一致
- ISO-2022-JP で改行をまたいで JIS X 0208 状態が続くケース
- ランダム編集を素朴なモデルと毎ステップ突き合わせ。追加キャッシュ 7 バイトで吐き出しを起こし、全 Undo → 元のバイト列と一致、全 Redo → 一致
- 全エンコーディング間 × 改行(Keep/LF/CRLF)× BOM の保存
- ストリームを 1〜9 バイトのランダム分割で流し込み(CRLF・UTF-16/32 の単位を分断)
- 索引構築中の編集(競合)

## ベンチ結果(2026-12-17, Linux クラウドコンテナ 4 vCPU, ページキャッシュ温まった状態)
事実(計測値):
- 1GB / 878万行の UTF-8 ログ: 索引構築 0.32 秒(約 3.4GB/s)、索引メモリ 1.5MB、構築後 RSS 3.8MB(匿名 1.3MB)、構築中ピーク RSS 約 68MB(64MB ごとに mmap ページを解放)
- 同 256MB 版: UTF-16LE(512MB)4.4GB/s、Shift_JIS 3.5GB/s、ISO-2022-JP 3.2GB/s、UTF-32BE(1GB)6.2GB/s
- ランダム位置 100 行のデコード: 28µs/回
- 1GB にランダム 1 文字挿入 1 万回: 126µs/回(ピース 2 万個)、全 Undo 0.85 秒、保存 1.0 秒
- logcat 風 1000 行/秒を stdin から: CPU 0.44%、RSS 4MB / 1 万行/秒: CPU 0.5%、RSS 16MB(キャッシュ上限 64MB で頭打ちの設計)
- 1GB を一気にパイプ: 1.1 秒、RSS 68MB

推測・注意:
- 旧 C# 実績(CPU 0.5% / 100MB)はアプリ全体の数字で、上はコア単体。UI 込みは Tauri 側ができてから比較が必要。
- mmap でランダムアクセスすると RSS(ファイル由来ページ)が増える(ランダム読み 1 万回で約 600MB)。これは OS が回収できるページキャッシュで匿名メモリは 1〜6MB。Mac での見え方は未確認。
- コールドキャッシュ(ディスクから初回)の速度は未計測。ディスク律速になるはず。

## 既知の制限 / 次の候補
- ピース列は Vec で編集ごとに O(ピース数)。1 万編集で 126µs/編集。必要になったら木構造へ。
- 連続入力の Undo 結合(1 文字ずつではなく単語単位など)は未実装。
- 改行のない巨大 1 行は、1 行まるごとデコードしてしまう(チャンク読込 + 表示折返しは未実装)。
- エンコーディング自動判定はヒューリスティック(BOM なし UTF-16 は ASCII の 0x00 頼み、SJIS/EUC はデコードエラー数比較)。
- 保存先が開いている元ファイル自身の場合、Unix では rename で置換(mmap は旧 inode を見続ける)。保存後に開き直す処理は呼び出し側。Windows は未対応(使用中ファイルの置換・一時ファイル削除)。
- ISO-2022-JP で書き出すと、encoding_rs の仕様で半角カナは全角になる。表現できない文字は '?' にして数を返す。

## ライセンス

MIT(`LICENSE`)。

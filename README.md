# kujira — 巨大テキスト省メモリ編集コア(Rust)

crate 名は `kujira-core`(crates.io の `kujira` は別プロジェクトが使用済み)、CLI は `kujira`。

GB 級のファイルを、ファイルサイズにほぼ依存しないメモリで表示・編集するためのコア。
UI は持たない(将来 Tauri フロントから使う想定)。動作確認用 CLI とベンチ付き。

## 構成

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
cargo build --release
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

MIT または Apache-2.0 のいずれか(`LICENSE-MIT` / `LICENSE-APACHE`)。

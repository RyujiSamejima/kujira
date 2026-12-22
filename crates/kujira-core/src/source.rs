//! 1つのバイト列(元ファイル / 追加バッファ / stdin ストリーム)とその疎な行インデックス。
//!
//! 行インデックスは k 行(既定64)ごとの行頭オフセットだけを持つ。値の上位8bitには
//! ISO-2022-JP のエスケープ状態を詰める(行の途中から正しくデコードするため)。
//! 間の行は都度スキャンする(memchr = SIMD)。

use crate::encoding::Encoding;
use crate::scan::{scan, split_term, ScanKind, Term};
use crate::segvec::SegVec;
use crate::store::Store;
use std::sync::{Condvar, Mutex};

const STATE_SHIFT: u32 = 56;
const OFF_MASK: u64 = (1 << STATE_SHIFT) - 1;

#[derive(Clone, Copy, Debug)]
pub struct IndexConfig {
    /// チェックポイント間隔(行)
    pub k: u64,
    /// チェックポイント配列の塊サイズ
    pub seg: usize,
    /// 構築スレッドが一度に読む量
    pub chunk: usize,
    /// 読み終えた mmap ページを RSS から外す
    pub release_pages: bool,
}

impl Default for IndexConfig {
    fn default() -> Self {
        Self { k: 64, seg: 65536, chunk: 4 << 20, release_pages: true }
    }
}

struct Index {
    cps: SegVec<u64>,
    /// 見つかった行末の数(=確定した行数)
    terms: u64,
    /// どこまでスキャンし終えたか(絶対オフセット)
    scanned: u64,
    jis: u8,
    done: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: u64,
    pub end: u64,
    pub jis: u8,
}

pub struct Source {
    pub(crate) store: Store,
    pub kind: ScanKind,
    pub enc: Encoding,
    /// BOM の長さ(行0の開始位置)
    pub base: u64,
    /// 末尾に伸び続ける(stdin / 追加バッファ)
    growing: bool,
    k: u64,
    idx: Mutex<Index>,
    cv: Condvar,
}

fn pack(off: u64, st: u8) -> u64 {
    debug_assert!(off <= OFF_MASK);
    off | ((st as u64) << STATE_SHIFT)
}
fn unpack(v: u64) -> (u64, u8) {
    (v & OFF_MASK, (v >> STATE_SHIFT) as u8)
}

impl Source {
    pub fn new(store: Store, kind: ScanKind, enc: Encoding, base: u64, growing: bool, cfg: &IndexConfig) -> Self {
        let mut cps = SegVec::new(cfg.seg);
        cps.push(pack(base, 0));
        Self {
            store,
            kind,
            enc,
            base,
            growing,
            k: cfg.k.max(1),
            idx: Mutex::new(Index { cps, terms: 0, scanned: base, jis: 0, done: false }),
            cv: Condvar::new(),
        }
    }

    /// 元ファイル用: 先頭から末尾まで別スレッドで行インデックスを作る。
    pub fn build_index(&self, chunk: usize, release_pages: bool) {
        let len = self.store.len();
        let (mut pos, mut terms, mut jis) = {
            let i = self.idx.lock().unwrap();
            (i.scanned, i.terms, i.jis)
        };
        let mut released = 0u64;
        let mut win = chunk.max(8);
        let k = self.k;
        loop {
            let end = (pos + win as u64).min(len);
            let eof = end == len;
            let bytes = self.store.read(pos, end);
            let mut new_cps = Vec::new();
            let (consumed, _) = scan(self.kind, &bytes, pos, &mut jis, eof, |off, st| {
                terms += 1;
                if terms % k == 0 {
                    new_cps.push(pack(off, st));
                }
                true
            });
            drop(bytes);
            pos += consumed as u64;
            {
                let mut i = self.idx.lock().unwrap();
                for c in new_cps {
                    i.cps.push(c);
                }
                i.terms = terms;
                i.scanned = pos;
                i.jis = jis;
                i.done = eof;
            }
            self.cv.notify_all();
            // madvise は 64MB ごとにまとめる(呼び出し回数を減らす)
            if release_pages && (pos - released >= 64 << 20 || eof) {
                self.store.release(released, pos);
                released = pos;
            }
            if eof {
                break;
            }
            win = if consumed == 0 { win * 2 } else { chunk.max(8) };
        }
    }

    /// 末尾にバイト列を追加してインデックスを進める(stdin / 追加バッファ)。
    pub fn append(&self, data: &[u8]) -> std::io::Result<()> {
        let Store::Append(a) = &self.store else { panic!("append on non-append store") };
        let mut i = self.idx.lock().unwrap();
        let old_len = {
            let mut a = a.lock().unwrap();
            let l = a.len();
            a.append(data)?;
            l
        };
        let k = self.k;
        let Index { cps, terms, scanned, jis, .. } = &mut *i;
        let mut on = |off: u64, st: u8| {
            *terms += 1;
            if *terms % k == 0 {
                cps.push(pack(off, st));
            }
            true
        };
        let consumed = if *scanned == old_len {
            scan(self.kind, data, old_len, jis, false, &mut on).0
        } else {
            let bytes = self.store.read(*scanned, old_len + data.len() as u64);
            scan(self.kind, &bytes, *scanned, jis, false, &mut on).0
        };
        *scanned += consumed as u64;
        drop(i);
        self.cv.notify_all();
        Ok(())
    }

    /// ストリーム終端(EOF)。保留中の CR などを確定させる。
    pub fn finish(&self) {
        let mut i = self.idx.lock().unwrap();
        let len = self.store.len();
        let k = self.k;
        let Index { cps, terms, scanned, jis, done } = &mut *i;
        let bytes = self.store.read(*scanned, len);
        let (c, _) = scan(self.kind, &bytes, *scanned, jis, true, |off, st| {
            *terms += 1;
            if *terms % k == 0 {
                cps.push(pack(off, st));
            }
            true
        });
        *scanned += c as u64;
        *done = true;
        drop(i);
        self.cv.notify_all();
    }

    pub fn is_done(&self) -> bool {
        self.idx.lock().unwrap().done
    }
    pub fn is_growing(&self) -> bool {
        self.growing
    }
    /// 確定した行末の数
    pub fn terms(&self) -> u64 {
        self.idx.lock().unwrap().terms
    }
    /// 見えている行数。構築中の元ファイルは確定行のみ、ストリームは書きかけの最終行も含む。
    pub fn line_count(&self) -> u64 {
        let i = self.idx.lock().unwrap();
        if i.done || self.growing { i.terms + 1 } else { i.terms }
    }
    /// 編集してよい行数(終端が確定している行)
    pub fn stable_lines(&self) -> u64 {
        let i = self.idx.lock().unwrap();
        if i.done { i.terms + 1 } else { i.terms }
    }
    pub fn scanned_bytes(&self) -> u64 {
        self.idx.lock().unwrap().scanned
    }
    pub fn len(&self) -> u64 {
        self.store.len()
    }
    pub fn index_heap_bytes(&self) -> usize {
        self.idx.lock().unwrap().cps.heap_bytes()
    }

    /// stable_lines() >= n か完了まで待つ。
    pub fn wait_stable(&self, n: u64) {
        let mut i = self.idx.lock().unwrap();
        while !i.done && i.terms < n {
            i = self.cv.wait(i).unwrap();
        }
    }
    pub fn wait_done(&self) {
        let mut i = self.idx.lock().unwrap();
        while !i.done {
            i = self.cv.wait(i).unwrap();
        }
    }

    /// 行 n の先頭 (オフセット, JIS状態)。n <= terms。
    pub fn line_start(&self, n: u64) -> (u64, u8) {
        let (cp, rem) = {
            let i = self.idx.lock().unwrap();
            assert!(n <= i.terms, "line_start({n}) > terms {}", i.terms);
            let c = n / self.k;
            (i.cps.get(c as usize).expect("checkpoint"), n - c * self.k)
        };
        let (off, st) = unpack(cp);
        if rem == 0 {
            return (off, st);
        }
        let mut r = (off, st);
        let mut left = rem;
        self.scan_forward(off, st, |o, s| {
            left -= 1;
            if left == 0 {
                r = (o, s);
                false
            } else {
                true
            }
        });
        r
    }

    /// (off, jis) から順に行頭を報告する。コールバックが false で停止。
    fn scan_forward<F: FnMut(u64, u8) -> bool>(&self, mut off: u64, mut jis: u8, mut f: F) {
        let len = self.store.len();
        let mut win: u64 = 64 << 10;
        while off < len {
            let end = (off + win).min(len);
            let eof = end == len;
            let bytes = self.store.read(off, end);
            let (c, stopped) = scan(self.kind, &bytes, off, &mut jis, eof, &mut f);
            if stopped || eof {
                return;
            }
            off += c as u64;
            win = if c == 0 { win * 2 } else { 64 << 10 };
        }
    }

    /// 行 [from, from+count) の範囲(行末込み)。見えている行数で切り詰める。
    pub fn spans(&self, from: u64, count: u64) -> Vec<Span> {
        let lc = self.line_count();
        let terms = self.terms();
        let to = from.saturating_add(count).min(lc);
        if from >= to {
            return Vec::new();
        }
        let (s, j) = self.line_start(from);
        let mut starts = Vec::with_capacity((to - from + 1) as usize);
        starts.push((s, j));
        let need = to.min(terms) - from;
        if need > 0 {
            let mut left = need;
            self.scan_forward(s, j, |o, st| {
                starts.push((o, st));
                left -= 1;
                left > 0
            });
        }
        let len = self.store.len();
        (0..(to - from) as usize)
            .map(|i| Span { start: starts[i].0, end: starts.get(i + 1).map(|x| x.0).unwrap_or(len), jis: starts[i].1 })
            .collect()
    }

    pub fn read(&self, start: u64, end: u64) -> std::borrow::Cow<'_, [u8]> {
        self.store.read(start, end)
    }

    /// 行のバイト列を (本文テキスト, 行末) にデコード。
    pub fn decode(&self, sp: Span) -> (String, Term) {
        let bytes = self.store.read(sp.start, sp.end);
        let (r, t) = split_term(self.kind, &bytes);
        let text = if self.kind == ScanKind::Record {
            String::from_utf8_lossy(&bytes[r]).into_owned()
        } else {
            crate::codec::decode_all(self.enc, sp.jis, &bytes[r])
        };
        (text, t)
    }

    /// 行の本文の終わり(行末を除く)
    pub fn content_end(&self, sp: Span) -> u64 {
        let bytes = self.store.read(sp.start, sp.end);
        let (r, _) = split_term(self.kind, &bytes);
        sp.start + r.end as u64
    }
}

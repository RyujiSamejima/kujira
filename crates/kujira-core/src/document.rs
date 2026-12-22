//! 行単位のピーステーブル + Undo/Redo。

use crate::encoding::{detect, sniff_bom, Encoding};
use crate::scan::{ScanKind, Term};
use crate::source::{IndexConfig, Source};
use crate::store::{AppendFile, Store};
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src {
    Orig,
    Add,
    Stream,
}

/// 開いたピース(末尾まで)を表す count。
pub const OPEN: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub src: Src,
    /// そのバッファ内の行番号
    pub start: u64,
    /// 行数。OPEN なら「バッファの末尾まで」(最後のピースのみ)
    pub count: u64,
}

/// 逆コマンド: 文書位置 + バッファ範囲(ピース列)。
#[derive(Clone, Debug)]
pub struct Edit {
    pub at: u64,
    pub removed: Vec<Piece>,
    pub inserted: Vec<Piece>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub term: Term,
}

#[derive(Debug)]
pub enum EditError {
    OutOfRange,
    NotCharBoundary,
    /// ストリームの書きかけ行など、まだ確定していない行
    NotStable,
    Io(io::Error),
}

impl From<io::Error> for EditError {
    fn from(e: io::Error) -> Self {
        EditError::Io(e)
    }
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for EditError {}

#[derive(Clone, Copy, Debug)]
pub struct DocOptions {
    /// None なら自動判定
    pub encoding: Option<Encoding>,
    pub index: IndexConfig,
    /// 追加バッファのメモリ上キャッシュ(超えたら一時ファイルへ吐き出し)
    pub add_cache: usize,
}

impl Default for DocOptions {
    fn default() -> Self {
        Self { encoding: None, index: IndexConfig::default(), add_cache: 64 << 20 }
    }
}

pub struct Document {
    pub(crate) orig: Arc<Source>,
    pub(crate) add: Source,
    pub(crate) stream: Option<Arc<Source>>,
    pub(crate) pieces: Vec<Piece>,
    starts: Vec<u64>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    builder: Option<JoinHandle<()>>,
}

/// stdin などから文書末尾へ流し込むためのハンドル(別スレッドへ渡せる)。
#[derive(Clone)]
pub struct StreamWriter(Arc<Source>);

impl StreamWriter {
    pub fn write(&self, data: &[u8]) -> io::Result<()> {
        self.0.append(data)
    }
    pub fn finish(&self) {
        self.0.finish()
    }
}

impl Document {
    pub fn open(path: impl AsRef<Path>, opts: DocOptions) -> io::Result<Document> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let store = if len == 0 {
            Store::Empty
        } else {
            // SAFETY: 外部からの書き換えは想定外(テキストエディタ一般と同じ前提)
            Store::Mmap(unsafe { memmap2::Mmap::map(&file)? })
        };
        let head = store.read(0, 64 << 10);
        let (enc, base) = match opts.encoding {
            None => detect(&head),
            Some(e) => match sniff_bom(&head) {
                Some((b, n)) if b == e => (e, n),
                _ => (e, 0),
            },
        };
        drop(head);
        #[cfg(unix)]
        if let Store::Mmap(m) = &store {
            let _ = m.advise(memmap2::Advice::Sequential);
        }
        let src = Arc::new(Source::new(store, ScanKind::for_encoding(enc), enc, base as u64, false, &opts.index));
        let s2 = src.clone();
        let cfg = opts.index;
        let builder = std::thread::Builder::new()
            .name("kujira-index".into())
            .spawn(move || s2.build_index(cfg.chunk, cfg.release_pages))?;
        let mut d = Self::with_sources(src, None, opts)?;
        d.builder = Some(builder);
        Ok(d)
    }

    /// stdin パイプ等の入力用。文書は空で始まり、StreamWriter で末尾に伸びる。
    pub fn from_stream(enc: Encoding, opts: DocOptions) -> io::Result<(Document, StreamWriter)> {
        let empty = Source::new(Store::Empty, ScanKind::for_encoding(enc), enc, 0, false, &opts.index);
        empty.finish();
        let st = Arc::new(Source::new(
            Store::Append(AppendFile::new_temp(opts.add_cache)?.into()),
            ScanKind::for_encoding(enc),
            enc,
            0,
            true,
            &opts.index,
        ));
        let mut d = Self::with_sources(Arc::new(empty), Some(st.clone()), opts)?;
        d.pieces = vec![Piece { src: Src::Stream, start: 0, count: OPEN }];
        d.recompute();
        Ok((d, StreamWriter(st)))
    }

    fn with_sources(orig: Arc<Source>, stream: Option<Arc<Source>>, opts: DocOptions) -> io::Result<Document> {
        let add = Source::new(
            Store::Append(AppendFile::new_temp(opts.add_cache)?.into()),
            ScanKind::Record,
            Encoding::Utf8,
            0,
            true,
            &opts.index,
        );
        let mut d = Document {
            orig,
            add,
            stream,
            pieces: vec![Piece { src: Src::Orig, start: 0, count: OPEN }],
            starts: vec![],
            undo: vec![],
            redo: vec![],
            builder: None,
        };
        d.recompute();
        Ok(d)
    }

    pub fn encoding(&self) -> Encoding {
        self.orig.enc
    }
    pub fn has_bom(&self) -> bool {
        self.orig.base > 0
    }
    pub fn orig(&self) -> &Source {
        &self.orig
    }
    pub fn add_buffer(&self) -> &Source {
        &self.add
    }
    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }
    pub fn add_flush_count(&self) -> u64 {
        match &self.add.store {
            Store::Append(a) => a.lock().unwrap().flush_count(),
            _ => 0,
        }
    }
    pub fn is_indexed(&self) -> bool {
        self.orig.is_done()
    }
    pub fn wait_indexed(&self) {
        self.orig.wait_done();
    }

    pub(crate) fn src(&self, s: Src) -> &Source {
        match s {
            Src::Orig => &self.orig,
            Src::Add => &self.add,
            Src::Stream => self.stream.as_deref().expect("stream source"),
        }
    }

    pub(crate) fn piece_len(&self, p: &Piece) -> u64 {
        if p.count == OPEN {
            self.src(p.src).line_count().saturating_sub(p.start)
        } else {
            p.count
        }
    }

    fn recompute(&mut self) {
        // 長さ0の閉じたピースを除き、連続するピースを合成する
        let mut out: Vec<Piece> = Vec::with_capacity(self.pieces.len());
        for p in self.pieces.drain(..) {
            if p.count == 0 {
                continue;
            }
            if let Some(q) = out.last_mut()
                && q.src == p.src && q.count != OPEN && q.start + q.count == p.start {
                    q.count = if p.count == OPEN { OPEN } else { q.count + p.count };
                    continue;
                }
            out.push(p);
        }
        self.pieces = out;
        let mut acc = 0u64;
        self.starts.clear();
        for i in 0..self.pieces.len() {
            self.starts.push(acc);
            if self.pieces[i].count != OPEN {
                acc += self.pieces[i].count;
            }
        }
    }

    pub fn line_count(&self) -> u64 {
        match self.pieces.last() {
            None => 0,
            Some(p) => self.starts.last().unwrap() + self.piece_len(p),
        }
    }

    /// 文書行 → (ピース番号, ピース内オフセット)
    fn locate(&self, line: u64) -> Option<(usize, u64)> {
        let i = self.starts.partition_point(|&s| s <= line).checked_sub(1)?;
        let off = line - self.starts[i];
        if off < self.piece_len(&self.pieces[i]) {
            Some((i, off))
        } else {
            None
        }
    }

    /// 表示用: 行 [first, first+n) をデコードして返す(見えている分だけ)。
    pub fn lines(&self, first: u64, n: u64) -> Vec<Line> {
        // 構築中/ストリーム中の「見えている最後の行」は本当の最終行ではないので行末を消さない
        let complete = self.orig.is_done() && self.stream.as_ref().is_none_or(|s| s.is_done());
        let total = self.line_count();
        let mut out = Vec::new();
        let mut line = first;
        let end = first.saturating_add(n).min(total);
        while line < end {
            let Some((i, off)) = self.locate(line) else { break };
            let p = self.pieces[i];
            let take = (self.piece_len(&p) - off).min(end - line);
            let src = self.src(p.src);
            let spans = src.spans(p.start + off, take);
            if spans.is_empty() {
                break;
            }
            for sp in spans {
                let (text, term) = src.decode(sp);
                out.push(Line { text, term });
                line += 1;
            }
        }
        if let Some(l) = out.last_mut()
            && complete && line == total {
                l.term = Term::None;
            }
        out
    }

    pub fn line(&self, n: u64) -> Option<Line> {
        self.lines(n, 1).pop()
    }

    /// 行 l までを編集可能にする(元ファイル構築中なら待つ、ストリームの未確定行ならエラー)。
    fn ensure_stable(&self, l: u64) -> Result<(), EditError> {
        if self.line_count() <= l && !self.orig.is_done() {
            // 元ファイルの構築を待つ(行数が伸びる)
            self.orig.wait_stable(l + 1);
        }
        let (i, off) = self.locate(l).ok_or(EditError::OutOfRange)?;
        let p = self.pieces[i];
        if p.count == OPEN {
            let src = self.src(p.src);
            let need = p.start + off + 1;
            if src.stable_lines() < need {
                if src.is_growing() {
                    return Err(EditError::NotStable);
                }
                src.wait_stable(need);
            }
        }
        Ok(())
    }

    /// 文書行 line の直前でピースを分割し、そこから始まるピースの番号を返す。
    /// 開いたピースの長さは別スレッドで伸びうるので、ここでは長さを参照しない(呼び出し側が line <= 行数 を保証)。
    fn split_at(&mut self, line: u64) -> usize {
        let Some(i) = self.starts.partition_point(|&s| s <= line).checked_sub(1) else { return 0 };
        let p = self.pieces[i];
        let off = line - self.starts[i];
        if off == 0 {
            return i;
        }
        if p.count != OPEN && off >= p.count {
            debug_assert!(i + 1 == self.pieces.len() && off == p.count);
            return i + 1;
        }
        self.pieces[i] = Piece { count: off, ..p };
        let right = Piece { start: p.start + off, count: if p.count == OPEN { OPEN } else { p.count - off }, ..p };
        self.pieces.insert(i + 1, right);
        self.starts.insert(i + 1, self.starts[i] + off);
        i + 1
    }

    /// 文書行 [at, at+n) を new で置き換え、取り除いたピースを返す。
    fn replace_lines(&mut self, at: u64, n: u64, new: &[Piece]) -> Vec<Piece> {
        let i0 = self.split_at(at);
        let i1 = self.split_at(at + n);
        let removed: Vec<Piece> = self.pieces.splice(i0..i1, new.iter().copied()).collect();
        self.recompute();
        removed
    }

    fn append_records(&mut self, lines: &[(&str, Term)]) -> io::Result<Piece> {
        let start = self.add.terms();
        let mut buf = Vec::with_capacity(lines.iter().map(|l| l.0.len() + 2).sum());
        for (t, term) in lines {
            buf.push(term.record_byte());
            buf.extend_from_slice(t.as_bytes());
            buf.push(b'\n');
        }
        self.add.append(&buf)?;
        Ok(Piece { src: Src::Add, start, count: lines.len() as u64 })
    }

    /// (l0,c0)〜(l1,c1) を text で置き換える。c は行内の UTF-8 バイト位置。
    /// 戻り値は挿入テキスト末尾の位置。
    pub fn replace(&mut self, l0: u64, c0: usize, l1: u64, c1: usize, text: &str) -> Result<(u64, usize), EditError> {
        if l1 < l0 || (l0 == l1 && c1 < c0) {
            return Err(EditError::OutOfRange);
        }
        self.ensure_stable(l1)?;
        let a = self.line(l0).ok_or(EditError::OutOfRange)?;
        let b = if l1 == l0 { a.clone() } else { self.line(l1).ok_or(EditError::OutOfRange)? };
        if c0 > a.text.len() || c1 > b.text.len() {
            return Err(EditError::OutOfRange);
        }
        if !a.text.is_char_boundary(c0) || !b.text.is_char_boundary(c1) {
            return Err(EditError::NotCharBoundary);
        }
        let is_last = self.orig.is_done() && l1 + 1 == self.line_count();
        let tail_term = if is_last { Term::None } else { b.term };
        let mut s = String::with_capacity(c0 + text.len() + b.text.len() - c1);
        s.push_str(&a.text[..c0]);
        s.push_str(text);
        s.push_str(&b.text[c1..]);
        let segs = split_lines(&s, tail_term);
        let piece = self.append_records(&segs)?;
        let removed = self.replace_lines(l0, l1 - l0 + 1, &[piece]);
        self.undo.push(Edit { at: l0, removed, inserted: vec![piece] });
        self.redo.clear();
        let last = segs.last().unwrap().0;
        let end_line = l0 + segs.len() as u64 - 1;
        let end_col = last.len() - (b.text.len() - c1);
        Ok((end_line, end_col))
    }

    pub fn insert(&mut self, l: u64, c: usize, text: &str) -> Result<(u64, usize), EditError> {
        self.replace(l, c, l, c, text)
    }
    pub fn delete(&mut self, l0: u64, c0: usize, l1: u64, c1: usize) -> Result<(u64, usize), EditError> {
        self.replace(l0, c0, l1, c1, "")
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    /// 戻り値: 変更のあった文書行
    pub fn undo(&mut self) -> Option<u64> {
        let e = self.undo.pop()?;
        let n: u64 = e.inserted.iter().map(|p| p.count).sum();
        self.replace_lines(e.at, n, &e.removed);
        let at = e.at;
        self.redo.push(e);
        Some(at)
    }
    pub fn redo(&mut self) -> Option<u64> {
        let e = self.redo.pop()?;
        let n: u64 = e.removed.iter().map(|p| p.count).sum();
        self.replace_lines(e.at, n, &e.inserted);
        let at = e.at;
        self.undo.push(e);
        Some(at)
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        // 構築スレッドは Arc<Source> を持っているので detach でよい
        let _ = self.builder.take();
    }
}

/// 文字列を行に分ける(CRLF / CR / LF)。最後の断片の行末は tail。
pub(crate) fn split_lines(s: &str, tail: Term) -> Vec<(&str, Term)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while let Some(p) = memchr::memchr2(b'\r', b'\n', &b[i..]) {
        let p = i + p;
        let (t, next) = if b[p] == b'\n' {
            (Term::Lf, p + 1)
        } else if b.get(p + 1) == Some(&b'\n') {
            (Term::CrLf, p + 2)
        } else {
            (Term::Cr, p + 1)
        };
        out.push((&s[start..p], t));
        start = next;
        i = next;
    }
    out.push((&s[start..], tail));
    out
}

impl Document {
    /// ストリーム入力の累計バイト数
    pub fn stream_len(&self) -> u64 {
        self.stream.as_ref().map(|s| s.len()).unwrap_or(0)
    }
}

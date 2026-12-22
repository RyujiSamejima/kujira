//! 保存: 任意のエンコーディング / BOM / 改行コード。
//! 元ファイル由来のピースで「同じエンコーディング・改行そのまま」なら元バイトをそのまま書き戻す。

use crate::codec::{NewlineConv, TextDecoder, TextEncoder};
use crate::document::{Document, Src};
use crate::encoding::Encoding;
use crate::scan::{Term, JIS_ESC};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewlineMode {
    /// 行ごとの元の改行を保つ
    Keep,
    Lf,
    CrLf,
    Cr,
}

impl NewlineMode {
    fn target(self) -> Option<Term> {
        match self {
            NewlineMode::Keep => None,
            NewlineMode::Lf => Some(Term::Lf),
            NewlineMode::CrLf => Some(Term::CrLf),
            NewlineMode::Cr => Some(Term::Cr),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SaveOptions {
    pub encoding: Encoding,
    pub bom: bool,
    pub newline: NewlineMode,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SaveReport {
    pub bytes: u64,
    /// 元バイトのまま書いた量
    pub raw_bytes: u64,
    /// 変換先で表現できず '?' にした文字数
    pub unmappable: u64,
}

const CHUNK: u64 = 1 << 20;

struct Out<'w, W: Write> {
    w: &'w mut W,
    enc: TextEncoder,
    jis: bool,
    /// 出力側の現在の JIS 状態(元バイトをそのまま書いたときに追跡)
    jis_cur: u8,
    buf: Vec<u8>,
    rep: SaveReport,
}

impl<W: Write> Out<'_, W> {
    fn raw(&mut self, b: &[u8]) -> io::Result<()> {
        self.w.write_all(b)?;
        self.rep.bytes += b.len() as u64;
        self.rep.raw_bytes += b.len() as u64;
        Ok(())
    }
    fn text(&mut self, s: &str) -> io::Result<()> {
        if s.is_empty() {
            return Ok(());
        }
        if self.jis && self.jis_cur != 0 {
            self.w.write_all(JIS_ESC[0])?;
            self.rep.bytes += 3;
            self.jis_cur = 0;
        }
        self.buf.clear();
        self.enc.encode(s, &mut self.buf);
        self.w.write_all(&self.buf)?;
        self.rep.bytes += self.buf.len() as u64;
        Ok(())
    }
}

/// `<path>.kujira-tmp-<pid>-<n>` を新規作成する(既にある名前は避け、他のファイルを上書きしない)。
fn create_sibling_tmp(path: &Path) -> io::Result<(PathBuf, File)> {
    let mut n = 0u32;
    loop {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".kujira-tmp-{}-{n}", std::process::id()));
        match File::create_new(&name) {
            Ok(f) => return Ok((name.into(), f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

impl Document {
    pub fn default_save_options(&self) -> SaveOptions {
        SaveOptions { encoding: self.encoding(), bom: self.has_bom(), newline: NewlineMode::Keep }
    }

    /// 同じディレクトリの一時ファイルに書いてから置き換える。
    /// 既存ファイルのパーミッションは引き継ぎ、シンボリックリンクはリンク先を置き換える。
    pub fn save(&self, path: impl AsRef<Path>, opts: SaveOptions) -> io::Result<SaveReport> {
        let path = match std::fs::canonicalize(path.as_ref()) {
            Ok(p) => p,
            Err(e) if e.kind() == io::ErrorKind::NotFound => path.as_ref().to_path_buf(),
            Err(e) => return Err(e),
        };
        let (tmp, f) = create_sibling_tmp(&path)?;
        let rep = self.write_and_replace(f, &tmp, &path, opts);
        if rep.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        rep
    }

    fn write_and_replace(&self, f: File, tmp: &Path, path: &Path, opts: SaveOptions) -> io::Result<SaveReport> {
        #[cfg(unix)]
        if let Ok(m) = std::fs::metadata(path) {
            f.set_permissions(m.permissions())?;
        }
        let mut w = io::BufWriter::with_capacity(1 << 20, f);
        let rep = self.save_to(&mut w, opts)?;
        let f = w.into_inner().map_err(|e| e.into_error())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(tmp, path)?;
        Ok(rep)
    }

    pub fn save_to<W: Write>(&self, w: &mut W, opts: SaveOptions) -> io::Result<SaveReport> {
        self.wait_indexed();
        let target = opts.newline.target();
        let mut o = Out {
            w,
            enc: TextEncoder::new(opts.encoding),
            jis: opts.encoding == Encoding::Iso2022Jp,
            jis_cur: 0,
            buf: Vec::new(),
            rep: SaveReport::default(),
        };
        if opts.bom {
            o.raw(opts.encoding.bom())?;
            o.rep.raw_bytes -= opts.encoding.bom().len() as u64;
        }
        let lens: Vec<u64> = self.pieces.iter().map(|p| self.piece_len(p)).collect();
        let last_nonempty = lens.iter().rposition(|&l| l > 0);
        for (i, p) in self.pieces.iter().enumerate() {
            let len = lens[i];
            if len == 0 {
                continue;
            }
            let is_last = Some(i) == last_nonempty;
            let src = self.src(p.src);
            match p.src {
                Src::Add => {
                    let mut text = String::new();
                    let mut done = 0u64;
                    while done < len {
                        let n = (len - done).min(4096);
                        let spans = src.spans(p.start + done, n);
                        for (j, sp) in spans.iter().enumerate() {
                            let (t, term) = src.decode(*sp);
                            text.push_str(&t);
                            let last_line = is_last && done + j as u64 + 1 == len;
                            let term = if last_line { Term::None } else { target.filter(|_| term != Term::None).unwrap_or(term) };
                            text.push_str(term.as_str());
                        }
                        done += n;
                        if text.len() as u64 >= CHUNK {
                            o.text(&text)?;
                            text.clear();
                        }
                    }
                    o.text(&text)?;
                }
                Src::Orig | Src::Stream => {
                    let (start, sj) = src.line_start(p.start);
                    let last_line = p.start + len - 1;
                    let (end, ej) = if is_last {
                        let sp = src.spans(last_line, 1)[0];
                        (src.content_end(sp), 0)
                    } else if last_line < src.terms() {
                        src.line_start(last_line + 1)
                    } else {
                        (src.len(), 0)
                    };
                    if src.enc == opts.encoding && target.is_none() {
                        if o.jis && o.jis_cur != sj {
                            let e = JIS_ESC[sj as usize];
                            o.w.write_all(e)?;
                            o.rep.bytes += e.len() as u64;
                        }
                        let mut pos = start;
                        while pos < end {
                            let e = (pos + CHUNK).min(end);
                            let b = src.read(pos, e);
                            o.raw(&b)?;
                            pos = e;
                        }
                        o.jis_cur = ej;
                    } else {
                        let mut dec = TextDecoder::new(src.enc, sj);
                        let mut conv = NewlineConv::new(target);
                        let mut s = String::new();
                        let mut t = String::new();
                        let mut pos = start;
                        while pos < end {
                            let e = (pos + CHUNK).min(end);
                            let b = src.read(pos, e);
                            s.clear();
                            dec.decode(&b, &mut s, e == end);
                            t.clear();
                            conv.push(&s, &mut t);
                            o.text(&t)?;
                            pos = e;
                        }
                        t.clear();
                        conv.finish(&mut t);
                        o.text(&t)?;
                    }
                }
            }
        }
        o.rep.unmappable = o.enc.unmappable;
        o.w.flush()?;
        Ok(o.rep)
    }

    /// 文書全体を UTF-8 文字列で(テスト・小さい文書用)。
    pub fn text(&self) -> String {
        let mut v = Vec::new();
        self.save_to(&mut v, SaveOptions { encoding: Encoding::Utf8, bom: false, newline: NewlineMode::Keep }).unwrap();
        String::from_utf8(v).unwrap()
    }
}

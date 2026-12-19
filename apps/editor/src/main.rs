//! kujira サンプル: エディタ。
//!
//!   kujira-editor <file>
//!
//! フロントは薄く、列位置は JS の文字列単位(UTF-16)でやり取りする。
//! UTF-16 ⇔ コアの UTF-8 バイト位置の変換はここ(Rust 側)で行う。
//! IME の未確定文字列はフロントだけで描画し、確定したら `replace` を1回呼ぶ。
//!
//! LSP はこのバックエンドに置く想定(kujira-lsp)。いまは位置変換だけ使っている。

use kujira_core::{Document, DocOptions, EditError, Term};
use kujira_lsp::position::{utf8_to_utf16, utf16_to_utf8};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::State;

struct App {
    doc: Mutex<Option<Document>>,
    path: Mutex<Option<PathBuf>>,
}

#[derive(Serialize)]
struct View {
    first: u64,
    lines: Vec<String>,
    total: u64,
    done: bool,
}

#[derive(Serialize)]
struct Info {
    path: Option<String>,
    encoding: &'static str,
    bom: bool,
    can_undo: bool,
    can_redo: bool,
    rss: Option<u64>,
}

/// 編集後のキャレット(UTF-16 列)
#[derive(Serialize)]
struct Caret {
    line: u64,
    col: usize,
}

type R<T> = Result<T, String>;

fn err(e: EditError) -> String {
    e.to_string()
}

fn line_text(d: &Document, l: u64) -> R<String> {
    d.line(l).map(|l| l.text).ok_or_else(|| "OutOfRange".into())
}

fn caret_utf16(d: &Document, line: u64, byte: usize) -> R<Caret> {
    let t = line_text(d, line)?;
    Ok(Caret { line, col: utf8_to_utf16(&t, byte) })
}

fn with_doc<T>(app: &State<App>, f: impl FnOnce(&mut Document) -> R<T>) -> R<T> {
    let mut g = app.doc.lock().unwrap();
    let d = g.as_mut().ok_or("no document")?;
    f(d)
}

#[tauri::command]
fn open(app: State<App>, path: String) -> R<()> {
    let d = Document::open(&path, DocOptions::default()).map_err(|e| e.to_string())?;
    *app.doc.lock().unwrap() = Some(d);
    *app.path.lock().unwrap() = Some(path.into());
    Ok(())
}

#[tauri::command]
fn info(app: State<App>) -> R<Info> {
    let path = app.path.lock().unwrap().as_ref().map(|p| p.display().to_string());
    with_doc(&app, |d| {
        Ok(Info {
            path,
            encoding: d.encoding().name(),
            bom: d.has_bom(),
            can_undo: d.can_undo(),
            can_redo: d.can_redo(),
            rss: kujira_core::sys::current_rss().map(|r| r.0).or(Some(kujira_core::sys::usage().max_rss)),
        })
    })
}

#[tauri::command]
fn view(app: State<App>, first: u64, n: u64) -> R<View> {
    with_doc(&app, |d| {
        let lines = d.lines(first, n.min(1000)).into_iter().map(|l| l.text).collect();
        Ok(View { first, lines, total: d.line_count(), done: d.is_indexed() })
    })
}

/// (l0,c0)〜(l1,c1) を text に置換。c は UTF-16 列。
#[tauri::command]
fn replace(app: State<App>, l0: u64, c0: usize, l1: u64, c1: usize, text: String) -> R<Caret> {
    with_doc(&app, |d| {
        let b0 = utf16_to_utf8(&line_text(d, l0)?, c0);
        let b1 = utf16_to_utf8(&line_text(d, l1)?, c1);
        let text = with_doc_newline(d, l0, &text);
        let (el, eb) = d.replace(l0, b0, l1, b1, &text).map_err(err)?;
        caret_utf16(d, el, eb)
    })
}

/// 入力された改行(\n / \r\n / \r)を、その行の改行(最終行なら直前の行の改行、無ければ LF)にそろえる。
fn with_doc_newline(d: &Document, line: u64, text: &str) -> String {
    if !text.contains(['\n', '\r']) {
        return text.to_string();
    }
    let term = [Some(line), line.checked_sub(1)]
        .into_iter()
        .flatten()
        .filter_map(|l| d.line(l))
        .map(|l| l.term)
        .find(|t| *t != Term::None)
        .unwrap_or(Term::Lf);
    let norm = text.replace("\r\n", "\n").replace('\r', "\n");
    norm.replace('\n', term.as_str())
}

/// Backspace: 直前の1文字(コードポイント)か、行頭なら前の行の改行を消す。
#[tauri::command]
fn delete_back(app: State<App>, line: u64, col: usize) -> R<Caret> {
    with_doc(&app, |d| {
        let t = line_text(d, line)?;
        let b = utf16_to_utf8(&t, col);
        let (l0, b0) = if b > 0 {
            let p = t[..b].char_indices().next_back().map_or(0, |(i, _)| i);
            (line, p)
        } else if line > 0 {
            (line - 1, line_text(d, line - 1)?.len())
        } else {
            return Ok(Caret { line, col });
        };
        let (el, eb) = d.delete(l0, b0, line, b).map_err(err)?;
        caret_utf16(d, el, eb)
    })
}

/// Delete: 直後の1文字か、行末なら次の行と連結。
#[tauri::command]
fn delete_fwd(app: State<App>, line: u64, col: usize) -> R<Caret> {
    with_doc(&app, |d| {
        let t = line_text(d, line)?;
        let b = utf16_to_utf8(&t, col);
        let (l1, b1) = if b < t.len() {
            (line, b + t[b..].chars().next().map_or(0, char::len_utf8))
        } else if line + 1 < d.line_count() {
            (line + 1, 0)
        } else {
            return Ok(Caret { line, col });
        };
        let (el, eb) = d.delete(line, b, l1, b1).map_err(err)?;
        caret_utf16(d, el, eb)
    })
}

#[tauri::command]
fn undo(app: State<App>) -> R<Option<u64>> {
    with_doc(&app, |d| Ok(d.undo()))
}

#[tauri::command]
fn redo(app: State<App>) -> R<Option<u64>> {
    with_doc(&app, |d| Ok(d.redo()))
}

/// 元と同じエンコーディング・BOM・改行で保存。path 省略時は開いたファイルへ
/// (コア側で一時ファイルに書いてから rename で置き換える)。
#[tauri::command]
fn save(app: State<App>, path: Option<String>) -> R<u64> {
    let target: PathBuf = match path {
        Some(p) => p.into(),
        None => app.path.lock().unwrap().clone().ok_or("no path")?,
    };
    let bytes = {
        let g = app.doc.lock().unwrap();
        let d = g.as_ref().ok_or("no document")?;
        d.save(&target, d.default_save_options()).map_err(|e| e.to_string())?.bytes
    };
    // 保存したファイルを開き直す(mmap を新しいファイルへ。Undo 履歴はここで切れる)
    open(app, target.display().to_string())?;
    Ok(bytes)
}

fn main() {
    let app = App { doc: Mutex::new(None), path: Mutex::new(None) };
    if let Some(p) = std::env::args().nth(1) {
        match Document::open(&p, DocOptions::default()) {
            Ok(d) => {
                *app.doc.lock().unwrap() = Some(d);
                *app.path.lock().unwrap() = Some(p.into());
            }
            Err(e) => eprintln!("open {p}: {e}"),
        }
    }
    tauri::Builder::default()
        .manage(app)
        .invoke_handler(tauri::generate_handler![open, info, view, replace, delete_back, delete_fwd, undo, redo, save])
        .run(tauri::generate_context!())
        .expect("tauri");
}

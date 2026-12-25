//! エディタ / ログビューア共通の画面。文書は kujira-core が持ち、ここは
//! 「見えている行だけを毎回取り出して描く」ことと入力の受け渡しだけを行う。
//!
//! 位置は (行, 行内 UTF-8 バイト)。OS の IME とは「キャレットのある行」を 1 つの
//! 文書とみなして UTF-16 でやり取りする(GB 級の全文を渡さないため)。
//! 未確定文字列は文書に入れず重ねて描き、確定時に 1 回だけ文書へ入れる。

use crate::row::Row;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, Hsla, InspectorElementId, KeyBinding, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, PaintQuad, Pixels, Point, ScrollEvent, ShapedLine,
    SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill, point,
    prelude::*, px, relative, rgb, rgba, size,
};
use kujira_core::{DocOptions, Document, Term};
use kujira_lsp::position::{utf8_to_utf16, utf16_to_utf8};
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;

actions!(
    kujira,
    [
        Left, Right, Up, Down, SelectLeft, SelectRight, SelectUp, SelectDown, Home, End, SelectHome, SelectEnd,
        PageUp, PageDown, DocStart, DocEnd, SelectAll, Backspace, Delete, Enter, Tab, Copy, Cut, Paste, Undo, Redo,
        Save, Quit
    ]
);

/// コマンドの修飾キー(Mac は cmd、それ以外は ctrl)
#[cfg(target_os = "macos")]
macro_rules! cmd {
    () => {
        "cmd"
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! cmd {
    () => {
        "ctrl"
    };
}

pub fn bind_keys(cx: &mut App) {
    let c = Some("Kujira");
    cx.bind_keys([
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("shift-home", SelectHome, c),
        KeyBinding::new("shift-end", SelectEnd, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new(concat!(cmd!(), "-home"), DocStart, c),
        KeyBinding::new(concat!(cmd!(), "-end"), DocEnd, c),
        KeyBinding::new(concat!(cmd!(), "-a"), SelectAll, c),
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("enter", Enter, c),
        KeyBinding::new("shift-enter", Enter, c),
        KeyBinding::new("tab", Tab, c),
        KeyBinding::new(concat!(cmd!(), "-c"), Copy, c),
        KeyBinding::new(concat!(cmd!(), "-x"), Cut, c),
        KeyBinding::new(concat!(cmd!(), "-v"), Paste, c),
        KeyBinding::new(concat!(cmd!(), "-z"), Undo, c),
        KeyBinding::new(concat!(cmd!(), "-shift-z"), Redo, c),
        KeyBinding::new(concat!(cmd!(), "-s"), Save, c),
        KeyBinding::new(concat!(cmd!(), "-q"), Quit, None),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-left", Home, c),
            KeyBinding::new("cmd-right", End, c),
            KeyBinding::new("cmd-shift-left", SelectHome, c),
            KeyBinding::new("cmd-shift-right", SelectEnd, c),
            KeyBinding::new("cmd-up", DocStart, c),
            KeyBinding::new("cmd-down", DocEnd, c),
        ]);
    }
}

/// (行, 行内 UTF-8 バイト位置)
pub type Pos = (u64, usize);

/// クリップボードへ入れる上限。GB 級の全選択コピーでメモリを使い切らないため。
const COPY_MAX_BYTES: usize = 64 << 20;
const LINE_H: f32 = 20.;
const FONT_SIZE: f32 = 13.;
const BAR_W: f32 = 12.;
const PAD: f32 = 8.;
const POLL: Duration = Duration::from_millis(100);

struct Marked {
    text: String,
    /// 変換中の文節(text 内のバイト範囲)
    sel: Range<usize>,
}

struct PaintedRow {
    line: u64,
    row: Row,
    shaped: ShapedLine,
}

/// 直前に描いた内容。クリック位置と IME 候補窓の位置の計算に使う。
#[derive(Default)]
struct Painted {
    rows: Vec<PaintedRow>,
    bounds: Bounds<Pixels>,
    text_x: Pixels,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Text,
    Bar,
}

pub struct EditorView {
    doc: Document,
    path: Option<PathBuf>,
    name: SharedString,
    read_only: bool,
    /// 末尾に追従中(ログビューア)
    follow: bool,
    caret: Pos,
    anchor: Pos,
    /// 上下移動で保つ表示列(グラフェム数)
    goal: Option<usize>,
    marked: Option<Marked>,
    /// 先頭行(小数)と横スクロール
    top: f64,
    left: Pixels,
    reveal: bool,
    dirty: bool,
    status: SharedString,
    drag: Drag,
    painted: Painted,
    ime_log: bool,
    focus: FocusHandle,
}

impl EditorView {
    pub fn new(doc: Document, path: Option<PathBuf>, ime_log: bool, cx: &mut Context<Self>) -> Self {
        let read_only = path.is_none();
        let name = path.as_ref().map_or("stdin".into(), |p| p.display().to_string());
        // 索引の構築とストリームの伸びを監視し、変化があった時だけ描き直す
        cx.spawn(async move |this, cx| {
            let mut last = (0, false);
            loop {
                cx.background_executor().timer(POLL).await;
                let alive = this.update(cx, |v, cx| {
                    let now = (v.doc.line_count(), v.doc.is_indexed());
                    if now != last {
                        last = now;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        EditorView {
            doc,
            path,
            name: name.into(),
            read_only,
            follow: read_only,
            caret: (0, 0),
            anchor: (0, 0),
            goal: None,
            marked: None,
            top: 0.,
            left: px(0.),
            reveal: false,
            dirty: false,
            status: "".into(),
            drag: Drag::None,
            painted: Painted::default(),
            ime_log,
            focus: cx.focus_handle(),
        }
    }

    // ---- 位置と選択 ----

    fn line(&self, l: u64) -> String {
        self.doc.line(l).map(|l| l.text).unwrap_or_default()
    }
    fn last_line(&self) -> u64 {
        self.doc.line_count().saturating_sub(1)
    }
    fn selection(&self) -> (Pos, Pos) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }
    fn has_selection(&self) -> bool {
        self.caret != self.anchor
    }
    fn move_to(&mut self, p: Pos, select: bool, cx: &mut Context<Self>) {
        self.caret = p;
        if !select {
            self.anchor = p;
        }
        self.goal = None;
        self.reveal = true;
        self.follow = self.read_only && p.0 >= self.last_line();
        cx.notify();
    }
    fn prev_pos(&self, (l, c): Pos) -> Pos {
        if c > 0 {
            let t = self.line(l);
            let c = c.min(t.len());
            (l, t[..c].grapheme_indices(true).next_back().map_or(0, |(i, _)| i))
        } else if l > 0 {
            (l - 1, self.line(l - 1).len())
        } else {
            (0, 0)
        }
    }
    fn next_pos(&self, (l, c): Pos) -> Pos {
        let t = self.line(l);
        if c < t.len() {
            (l, c + t[c..].graphemes(true).next().map_or(0, str::len))
        } else if l < self.last_line() {
            (l + 1, 0)
        } else {
            (l, t.len())
        }
    }
    fn vertical(&mut self, delta: i64, select: bool, cx: &mut Context<Self>) {
        let (l, c) = self.caret;
        let goal = self.goal.unwrap_or_else(|| self.line(l)[..c].graphemes(true).count());
        let to = l.saturating_add_signed(delta).min(self.last_line());
        let t = self.line(to);
        let col = t.grapheme_indices(true).nth(goal).map_or(t.len(), |(i, _)| i);
        self.move_to((to, col), select, cx);
        self.goal = Some(goal);
    }
    fn visible_rows(&self) -> f64 {
        (f64::from(self.painted.bounds.size.height) / LINE_H as f64).max(1.)
    }
    fn max_top(&self) -> f64 {
        (self.doc.line_count() as f64 - self.visible_rows()).max(0.)
    }
    fn page(&mut self, dir: i64, cx: &mut Context<Self>) {
        let n = (self.visible_rows() as i64 - 1).max(1);
        self.top = (self.top + (dir * n) as f64).clamp(0., self.max_top());
        self.vertical(dir * n, false, cx);
    }

    // ---- 編集 ----

    /// 選択範囲や任意の範囲を text に置き換える。改行はその行の改行コードにそろえる。
    fn edit(&mut self, from: Pos, to: Pos, text: &str, cx: &mut Context<Self>) {
        if self.read_only || (from == to && text.is_empty()) {
            return;
        }
        let text = self.with_doc_newline(from.0, text);
        match self.doc.replace(from.0, from.1, to.0, to.1, &text) {
            Ok(p) => {
                self.dirty = true;
                self.status = "".into();
                self.move_to(p, false, cx);
            }
            Err(e) => {
                self.status = e.to_string().into();
                cx.notify();
            }
        }
    }
    fn replace_selection(&mut self, text: &str, cx: &mut Context<Self>) {
        let (a, b) = self.selection();
        self.edit(a, b, text, cx);
    }
    fn with_doc_newline(&self, line: u64, text: &str) -> String {
        if !text.contains(['\n', '\r']) {
            return text.to_string();
        }
        let term = [Some(line), line.checked_sub(1)]
            .into_iter()
            .flatten()
            .filter_map(|l| self.doc.line(l))
            .map(|l| l.term)
            .find(|t| *t != Term::None)
            .unwrap_or(Term::Lf);
        text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', term.as_str())
    }
    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection();
        let mut out = String::new();
        let mut l = a.0;
        while l <= b.0 {
            let lines = self.doc.lines(l, (b.0 - l + 1).min(4096));
            if lines.is_empty() {
                break;
            }
            for line in lines {
                let s = if l == a.0 { a.1 } else { 0 };
                let e = if l == b.0 { b.1 } else { line.text.len() };
                out.push_str(&line.text[s..e]);
                if l < b.0 {
                    out.push_str(line.term.as_str());
                }
                l += 1;
            }
            if out.len() > COPY_MAX_BYTES {
                return None;
            }
        }
        Some(out)
    }
    /// 戻り値: コピーできたか
    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.has_selection() {
            return false;
        }
        match self.selected_text() {
            Some(t) => {
                cx.write_to_clipboard(ClipboardItem::new_string(t));
                true
            }
            None => {
                self.status = format!("選択範囲が {} MiB を超えるためコピーしません", COPY_MAX_BYTES >> 20).into();
                cx.notify();
                false
            }
        }
    }
    fn history(&mut self, line: Option<u64>, cx: &mut Context<Self>) {
        if let Some(l) = line {
            self.dirty = true;
            self.move_to((l.min(self.last_line()), 0), false, cx);
        }
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else { return };
        let r = self
            .doc
            .save(&path, self.doc.default_save_options())
            // 保存後のファイルを開き直す(mmap を新しい方へ。Undo 履歴はここで切れる)
            .and_then(|rep| Ok((rep, Document::open(&path, DocOptions { encoding: Some(self.doc.encoding()), ..Default::default() })?)));
        self.status = match r {
            Ok((rep, doc)) => {
                // 索引の途中だと行数が足りず画面が先頭へ飛ぶので待つ(1GB で約 0.3 秒)
                doc.wait_indexed();
                self.doc = doc;
                self.dirty = false;
                format!("保存しました ({} バイト)", rep.bytes).into()
            }
            Err(e) => format!("保存できません: {e}").into(),
        };
        cx.notify();
    }

    // ---- IME(キャレット行を 1 つの文書とみなす) ----

    /// 未確定文字列を差し込んだキャレット行
    fn composed(&self) -> String {
        let mut t = self.line(self.caret.0);
        if let Some(m) = &self.marked {
            t.insert_str(self.caret.1, &m.text);
        }
        t
    }
    /// 選択範囲のうちキャレット行に入る部分(composed 内のバイト範囲)
    fn line_selection(&self) -> Range<usize> {
        if let Some(m) = &self.marked {
            return self.caret.1 + m.sel.start..self.caret.1 + m.sel.end;
        }
        let (a, b) = self.selection();
        let s = if a.0 == self.caret.0 { a.1 } else { 0 };
        let e = if b.0 == self.caret.0 { b.1 } else { self.caret.1 };
        s..e
    }
    fn to_utf16(t: &str, r: Range<usize>) -> Range<usize> {
        utf8_to_utf16(t, r.start)..utf8_to_utf16(t, r.end)
    }
    fn to_utf8(t: &str, r: &Range<usize>) -> Range<usize> {
        let s = utf16_to_utf8(t, r.start);
        s..utf16_to_utf8(t, r.end).max(s)
    }
    /// 未確定文字列の一部だけを置き換える要求なら、残りとつないだ全体を返す。
    /// 戻り値: (新しい未確定文字列, その中で text が始まる位置)
    fn splice_marked(&self, range: Option<&Range<usize>>, text: &str) -> (String, usize) {
        let (Some(m), Some(r)) = (&self.marked, range) else { return (text.to_string(), 0) };
        let r = Self::to_utf8(&self.composed(), r);
        let (ms, me) = (self.caret.1, self.caret.1 + m.text.len());
        if r.start < ms || r.end > me {
            return (text.to_string(), 0);
        }
        let (head, tail) = (&m.text[..r.start - ms], &m.text[r.end - ms..]);
        (format!("{head}{text}{tail}"), head.len())
    }
    /// range(無ければ選択範囲)を選択し直す。IME の再変換・長押し入力用。
    fn select_ime_range(&mut self, range: Option<&Range<usize>>) {
        let Some(r) = range else { return };
        let t = self.line(self.caret.0);
        // 選択が複数行にまたがる時は、IME が見ている範囲=選択範囲全体とみなす
        if *r == Self::to_utf16(&t, self.line_selection()) {
            return;
        }
        let r = Self::to_utf8(&t, r);
        self.anchor = (self.caret.0, r.start);
        self.caret.1 = r.end;
    }
    fn log_ime(&self, what: std::fmt::Arguments) {
        if self.ime_log {
            eprintln!("[ime] {what}");
        }
    }

    // ---- マウス ----

    fn hit(&self, p: Point<Pixels>) -> Pos {
        let y = f64::from(p.y - self.painted.bounds.top()) / LINE_H as f64;
        let l = ((self.top + y).max(0.) as u64).min(self.last_line());
        let Some(r) = self.painted.rows.iter().find(|r| r.line == l) else {
            return (l, 0);
        };
        (l, r.row.to_src(r.shaped.closest_index_for_x(p.x - self.painted.text_x)))
    }
    fn drag_bar(&mut self, y: Pixels) {
        let b = self.painted.bounds;
        let f = f64::from((y - b.top()) / b.size.height).clamp(0., 1.);
        self.top = f * self.max_top();
        self.follow = self.read_only && f >= 1.;
    }
    fn on_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.unmark_text(window, cx);
        if e.position.x >= self.painted.bounds.right() - px(BAR_W) {
            self.drag = Drag::Bar;
            self.drag_bar(e.position.y);
            cx.notify();
            return;
        }
        self.drag = Drag::Text;
        let p = self.hit(e.position);
        if e.click_count == 2 {
            let t = self.line(p.0);
            let (s, w) = t.split_word_bound_indices().rfind(|(i, _)| *i <= p.1).unwrap_or((0, ""));
            let end = (p.0, s + w.len());
            self.move_to((p.0, s), false, cx);
            self.move_to(end, true, cx);
        } else {
            self.move_to(p, e.modifiers.shift, cx);
        }
    }
    fn on_mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.pressed_button != Some(MouseButton::Left) {
            self.drag = Drag::None;
        }
        match self.drag {
            Drag::None => {}
            Drag::Bar => {
                self.drag_bar(e.position.y);
                cx.notify();
            }
            Drag::Text => self.move_to(self.hit(e.position), true, cx),
        }
    }
    fn on_scroll(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let d = e.delta.pixel_delta(px(LINE_H));
        self.top = (self.top - f64::from(d.y) / LINE_H as f64).clamp(0., self.max_top());
        self.left = (self.left - d.x).max(px(0.));
        self.follow = self.read_only && self.top >= self.max_top();
        cx.notify();
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(&mut self, r: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let t = self.composed();
        let r = Self::to_utf8(&t, &r);
        *actual = Some(Self::to_utf16(&t, r.clone()));
        Some(t[r].to_string())
    }
    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: Self::to_utf16(&self.composed(), self.line_selection()),
            reversed: self.marked.is_none() && self.caret < self.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let m = self.marked.as_ref()?;
        Some(Self::to_utf16(&self.composed(), self.caret.1..self.caret.1 + m.text.len()))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        // 未確定のまま終わらせる = 今の文字列で確定
        if let Some(m) = self.marked.take() {
            self.log_ime(format_args!("unmark -> 確定 {:?}", m.text));
            self.replace_selection(&m.text, cx);
        }
    }
    fn replace_text_in_range(&mut self, r: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.log_ime(format_args!("確定 {text:?} range={r:?} 変換中={}", self.marked.is_some()));
        if self.marked.is_some() {
            let (text, _) = self.splice_marked(r.as_ref(), text);
            self.marked = None;
            self.replace_selection(&text, cx);
            cx.notify();
        } else if !(r.is_none() && text.is_empty()) {
            // (None, "") は Windows の IME が「変換文字列なし」の意味で送ってくる。選択を消さない。
            self.select_ime_range(r.as_ref());
            self.replace_selection(text, cx);
        }
    }
    fn replace_and_mark_text_in_range(&mut self, r: Option<Range<usize>>, text: &str, sel: Option<Range<usize>>, _: &mut Window, cx: &mut Context<Self>) {
        self.log_ime(format_args!("変換中 {text:?} range={r:?} sel={sel:?}"));
        if self.read_only {
            return;
        }
        let (full, at) = self.splice_marked(r.as_ref(), text);
        if self.marked.is_none() && !text.is_empty() {
            // 変換開始。選択範囲はここで消す
            self.select_ime_range(r.as_ref());
            self.replace_selection("", cx);
        }
        let sel = sel.map_or(text.len()..text.len(), |s| Self::to_utf8(text, &s));
        self.marked = (!full.is_empty()).then(|| Marked { text: full, sel: at + sel.start..at + sel.end });
        self.reveal = true;
        cx.notify();
    }
    fn bounds_for_range(&mut self, r: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let r = Self::to_utf8(&self.composed(), &r);
        let row = self.painted.rows.iter().find(|r| r.line == self.caret.0)?;
        let x = |i| self.painted.text_x + row.shaped.x_for_index(row.row.to_disp(i));
        let y = self.painted.bounds.top() + px(((self.caret.0 as f64 - self.top) * LINE_H as f64) as f32);
        Some(Bounds::from_corners(point(x(r.start), y), point(x(r.end), y + px(LINE_H))))
    }
    fn character_index_for_point(&mut self, p: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let (l, c) = self.hit(p);
        (l == self.caret.0).then(|| utf8_to_utf16(&self.composed(), c))
    }
    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.read_only
    }
}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// アクションの登録。変換中のキーは IME のものなので何もしない。
macro_rules! on {
    ($div:expr, $cx:expr, $($action:ident => |$v:ident, $c:ident| $body:expr;)*) => {
        $div$(.on_action($cx.listener(|$v: &mut EditorView, _: &$action, _, $c| {
            if $v.marked.is_none() { $body; }
        })))*
    };
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_window_title(&format!("{}{} - kujira", if self.dirty { "● " } else { "" }, self.name));
        let mem = kujira_core::sys::current_rss().map(|r| format!("{} MiB", r.0 >> 20)).unwrap_or_default();
        let left = format!(
            "{}{}  {}",
            if self.dirty { "● " } else { "" },
            self.name,
            if self.status.is_empty() && self.follow { "末尾に追従中" } else { &self.status }
        );
        let right = format!(
            "{} 行{}   {}:{}   {}{}   {}",
            self.doc.line_count(),
            if self.doc.is_indexed() { "" } else { "…" },
            self.caret.0 + 1,
            self.line(self.caret.0).get(..self.caret.1).map_or(0, |t| t.graphemes(true).count()) + 1,
            self.doc.encoding().name(),
            if self.doc.has_bom() { " BOM" } else { "" },
            mem,
        );
        let root = div()
            .key_context("Kujira")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x16181d))
            .text_color(rgb(0xd7dae0))
            .font_family(font_family())
            .text_size(px(FONT_SIZE))
            .line_height(px(LINE_H));
        let root = on!(root, cx,
            Left => |v, cx| {
                let p = if v.has_selection() { v.selection().0 } else { v.prev_pos(v.caret) };
                v.move_to(p, false, cx)
            };
            Right => |v, cx| {
                let p = if v.has_selection() { v.selection().1 } else { v.next_pos(v.caret) };
                v.move_to(p, false, cx)
            };
            Up => |v, cx| v.vertical(-1, false, cx);
            Down => |v, cx| v.vertical(1, false, cx);
            SelectLeft => |v, cx| v.move_to(v.prev_pos(v.caret), true, cx);
            SelectRight => |v, cx| v.move_to(v.next_pos(v.caret), true, cx);
            SelectUp => |v, cx| v.vertical(-1, true, cx);
            SelectDown => |v, cx| v.vertical(1, true, cx);
            Home => |v, cx| v.move_to((v.caret.0, 0), false, cx);
            End => |v, cx| v.move_to((v.caret.0, v.line(v.caret.0).len()), false, cx);
            SelectHome => |v, cx| v.move_to((v.caret.0, 0), true, cx);
            SelectEnd => |v, cx| v.move_to((v.caret.0, v.line(v.caret.0).len()), true, cx);
            PageUp => |v, cx| v.page(-1, cx);
            PageDown => |v, cx| v.page(1, cx);
            DocStart => |v, cx| v.move_to((0, 0), false, cx);
            DocEnd => |v, cx| v.move_to((v.last_line(), v.line(v.last_line()).len()), false, cx);
            SelectAll => |v, cx| {
                // 画面は動かさない
                v.anchor = (0, 0);
                v.caret = (v.last_line(), v.line(v.last_line()).len());
                cx.notify()
            };
            Backspace => |v, cx| {
                if !v.has_selection() { v.anchor = v.prev_pos(v.caret) }
                v.replace_selection("", cx)
            };
            Delete => |v, cx| {
                if !v.has_selection() { v.anchor = v.next_pos(v.caret) }
                v.replace_selection("", cx)
            };
            Enter => |v, cx| v.replace_selection("\n", cx);
            Tab => |v, cx| v.replace_selection("\t", cx);
            Copy => |v, cx| v.copy_selection(cx);
            Cut => |v, cx| if !v.read_only && v.copy_selection(cx) { v.replace_selection("", cx) };
            Paste => |v, cx| if let Some(t) = cx.read_from_clipboard().and_then(|i| i.text()) { v.replace_selection(&t, cx) };
            Undo => |v, cx| { let l = v.doc.undo(); v.history(l, cx) };
            Redo => |v, cx| { let l = v.doc.redo(); v.history(l, cx) };
            Save => |v, cx| v.save(cx);
        );
        root.child(
            div()
                .flex_1()
                .min_h_0()
                .cursor(CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                .on_mouse_move(cx.listener(Self::on_mouse_move))
                .on_scroll(cx.listener(Self::on_scroll))
                .child(TextArea(cx.entity())),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .px_2()
                .py_1()
                .text_size(px(11.))
                .bg(rgb(0x1f232b))
                .text_color(rgb(0x9aa3b2))
                .child(left)
                .child(right),
        )
    }
}

fn font_family() -> SharedString {
    if cfg!(target_os = "macos") {
        "Menlo".into()
    } else if cfg!(windows) {
        "Consolas".into()
    } else {
        "Noto Sans Mono CJK JP".into()
    }
}

/// 見えている行だけを描く要素
struct TextArea(Entity<EditorView>);

struct Frame {
    back: Vec<PaintQuad>,
    front: Vec<PaintQuad>,
    /// (行番号, y)
    numbers: Vec<(ShapedLine, Pixels)>,
    text_clip: Bounds<Pixels>,
}

impl Element for TextArea {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Frame {
        let font = window.text_style().font();
        let color = window.text_style().color;
        let run = |len: usize, color: Hsla, underline: Option<f32>| TextRun {
            len,
            font: font.clone(),
            color,
            background_color: None,
            underline: underline.map(|t| UnderlineStyle { color: Some(color), thickness: px(t), wavy: false }),
            strikethrough: None,
        };
        let ts = window.text_system().clone();
        let shape = |t: String, runs: &[TextRun]| ts.shape_line(t.into(), px(FONT_SIZE), runs, None);
        let em = shape("0".into(), &[run(1, color, None)]).width();

        self.0.update(cx, |v, _| {
            v.painted.bounds = bounds;
            let total = v.doc.line_count();
            let digits = total.max(1).to_string().len().max(3);
            let gutter = em * (digits as f32) + px(PAD * 2.);
            let text_w = bounds.size.width - gutter - px(BAR_W);

            // 縦位置
            let visible = v.visible_rows();
            if v.follow {
                v.top = v.max_top();
            } else if v.reveal {
                let l = v.caret.0 as f64;
                v.top = v.top.min(l).max(l + 1. - visible);
            }
            v.top = v.top.clamp(0., v.max_top());

            // 見えている行だけデコードして整形する
            let first = v.top as u64;
            let count = (visible + v.top.fract()).ceil() as u64;
            let mut rows = Vec::with_capacity(count as usize);
            for (i, line) in v.doc.lines(first, count).into_iter().enumerate() {
                let l = first + i as u64;
                let mark = v.marked.as_ref().filter(|_| l == v.caret.0);
                let mut src = line.text;
                if let Some(m) = mark {
                    src.insert_str(v.caret.1, &m.text);
                }
                let row = Row::new(&src);
                let mut runs = vec![];
                if let Some(m) = mark {
                    // 未確定は下線、変換中の文節は太い下線
                    let c = v.caret.1;
                    let d = |i: usize| row.to_disp(c + i);
                    let mut at = 0;
                    for (end, u) in [
                        (d(0), None),
                        (d(m.sel.start), Some(1.)),
                        (d(m.sel.end), Some(2.)),
                        (d(m.text.len()), Some(1.)),
                        (row.text.len(), None),
                    ] {
                        if end > at {
                            runs.push(run(end - at, color, u));
                            at = end;
                        }
                    }
                } else {
                    runs.push(run(row.text.len(), color, None));
                }
                let shaped = shape(row.text.clone(), &runs);
                rows.push(PaintedRow { line: l, row, shaped });
            }

            // キャレット(変換中は未確定文字列の中)と横位置
            let caret_src = v.line_selection_end();
            let caret_x = rows.iter().find(|r| r.line == v.caret.0).map(|r| r.shaped.x_for_index(r.row.to_disp(caret_src)));
            if std::mem::take(&mut v.reveal)
                && let Some(x) = caret_x
            {
                v.left = v.left.min(x).max(x + em * 2. - text_w).max(px(0.));
            }
            let text_x = bounds.left() + gutter - v.left;
            let y_of = |l: u64| bounds.top() + px(((l as f64 - v.top) * LINE_H as f64) as f32);

            let mut back = vec![];
            let mut front = vec![];
            let mut numbers = vec![];
            let (a, b) = v.selection();
            for r in &rows {
                let y = y_of(r.line);
                if r.line == v.caret.0 && !v.read_only {
                    let full = Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(LINE_H)));
                    back.push(fill(full, rgb(0x1c2027)));
                }
                if a != b && (a.0..=b.0).contains(&r.line) {
                    let x = |i| text_x + r.shaped.x_for_index(r.row.to_disp(i));
                    let s = if r.line == a.0 { x(a.1) } else { text_x };
                    // 行末の改行も選択に入っていることを 1 文字分の幅で示す
                    let e = if r.line == b.0 { x(b.1) } else { text_x + r.shaped.width() + em };
                    let q = Bounds::from_corners(point(s, y), point(e, y + px(LINE_H)));
                    front.push(fill(q, rgba(0x4c8dff50)));
                }
                let n = format!("{:>digits$}", r.line + 1);
                let c: Hsla = rgb(if r.line == v.caret.0 { 0x9aa3b2 } else { 0x4b5261 }).into();
                numbers.push((shape(n.clone(), &[run(n.len(), c, None)]), y));
            }
            if let Some(x) = caret_x.filter(|_| !v.read_only) {
                let q = Bounds::new(point(text_x + x, y_of(v.caret.0) + px(1.)), size(px(2.), px(LINE_H - 2.)));
                front.push(fill(q, rgb(0x5ec4ff)));
            }
            // スクロールバー
            if v.max_top() > 0. {
                let h = (bounds.size.height * (visible / total as f64) as f32).max(px(24.));
                let y = bounds.top() + (bounds.size.height - h) * (v.top / v.max_top()) as f32;
                let q = Bounds::new(point(bounds.right() - px(BAR_W - 2.), y), size(px(BAR_W - 4.), h));
                back.push(fill(q, rgb(0x3a4150)).corner_radii(px(4.)));
            }
            v.painted = Painted { rows, bounds, text_x };
            let text_clip = Bounds::new(point(bounds.left() + gutter, bounds.top()), size(text_w, bounds.size.height));
            Frame { back, front, numbers, text_clip }
        })
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), f: &mut Frame, window: &mut Window, cx: &mut App) {
        let focus = self.0.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        let mask = |bounds| Some(gpui::ContentMask { bounds, ..Default::default() });
        let painted = self.0.update(cx, |v, _| std::mem::take(&mut v.painted));
        window.with_content_mask(mask(bounds), |window| {
            for q in f.back.drain(..) {
                window.paint_quad(q);
            }
            for (n, y) in &f.numbers {
                let _ = n.paint(point(bounds.left() + px(PAD), *y), px(LINE_H), TextAlign::Left, None, window, cx);
            }
            window.with_content_mask(mask(f.text_clip), |window| {
                for q in f.front.drain(..) {
                    window.paint_quad(q);
                }
                let top = f.numbers.iter().map(|n| n.1);
                for (r, y) in painted.rows.iter().zip(top) {
                    let _ = r.shaped.paint(point(painted.text_x, y), px(LINE_H), TextAlign::Left, None, window, cx);
                }
            });
        });
        self.0.update(cx, |v, _| v.painted = painted);
    }
}

impl EditorView {
    /// 描画するキャレットの位置(composed 内のバイト位置)
    fn line_selection_end(&self) -> usize {
        self.caret.1 + self.marked.as_ref().map_or(0, |m| m.sel.end)
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

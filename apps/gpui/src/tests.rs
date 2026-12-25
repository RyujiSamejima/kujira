use super::*;
use gpui::{TestAppContext, VisualTestContext};

struct T<'a> {
    v: Entity<EditorView>,
    cx: &'a mut VisualTestContext,
    path: PathBuf,
    _dir: tempfile::TempDir,
}

fn open<'a>(text: &str, cx: &'a mut TestAppContext) -> T<'a> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.txt");
    std::fs::write(&path, text).unwrap();
    let doc = Document::open(&path, DocOptions::default()).unwrap();
    doc.wait_indexed();
    cx.update(bind_keys);
    let p = path.clone();
    let (v, cx) = cx.add_window_view(|window, cx| {
        let v = EditorView::new(doc, Some(p), false, cx);
        window.focus(&v.focus, cx);
        v
    });
    cx.run_until_parked();
    T { v, cx, path, _dir: dir }
}

impl T<'_> {
    fn go(&mut self, anchor: Pos, caret: Pos) {
        self.v.update(self.cx, |v, _| (v.anchor, v.caret) = (anchor, caret));
    }
    fn mark(&mut self, r: Option<Range<usize>>, t: &str, sel: Option<Range<usize>>) {
        self.v.update_in(self.cx, |v, w, cx| v.replace_and_mark_text_in_range(r, t, sel, w, cx));
        self.cx.run_until_parked();
    }
    fn commit(&mut self, r: Option<Range<usize>>, t: &str) {
        self.v.update_in(self.cx, |v, w, cx| v.replace_text_in_range(r, t, w, cx));
        self.cx.run_until_parked();
    }
    fn text(&mut self) -> String {
        self.v.read_with(self.cx, |v, _| v.doc.text())
    }
    fn caret(&mut self) -> Pos {
        self.v.read_with(self.cx, |v, _| v.caret)
    }
    fn marked(&mut self) -> Option<Range<usize>> {
        self.v.update_in(self.cx, |v, w, cx| v.marked_text_range(w, cx))
    }
}

#[gpui::test]
fn ime_commits_once(cx: &mut TestAppContext) {
    let mut t = open("a😀b\nx", cx);
    t.go((0, 5), (0, 5));
    t.mark(None, "に", None);
    t.mark(None, "にほん", None);
    t.mark(None, "日本", Some(0..2));
    // 変換中は文書を変えない。位置は UTF-16(a=1, 😀=2)
    assert_eq!(t.text(), "a😀b\nx");
    assert_eq!(t.marked(), Some(3..5));
    let sel = t.v.update_in(t.cx, |v, w, cx| v.selected_text_range(false, w, cx).unwrap().range);
    assert_eq!(sel, 3..5);
    // 変換中のキーは編集に使わない
    t.cx.dispatch_action(Enter);
    t.cx.dispatch_action(Backspace);
    t.commit(None, "日本");
    assert_eq!(t.text(), "a😀日本b\nx");
    assert_eq!((t.caret(), t.marked()), ((0, 11), None));
    // 確定後の unmark で二重に入らない
    t.v.update_in(t.cx, |v, w, cx| v.unmark_text(w, cx));
    t.cx.dispatch_action(Undo);
    assert_eq!(t.text(), "a😀b\nx");
    assert!(t.v.read_with(t.cx, |v, _| !v.doc.can_undo()));
}

#[gpui::test]
fn ime_cancel_unmark_and_ranges(cx: &mut TestAppContext) {
    let mut t = open("abc\ndef\nghi", cx);
    // 取り消し
    t.mark(None, "か", None);
    t.mark(None, "", None);
    assert_eq!((t.text().as_str(), t.marked()), ("abc\ndef\nghi", None));
    // フォーカス移動など: その時の文字列で確定
    t.mark(None, "か", None);
    t.v.update_in(t.cx, |v, w, cx| v.unmark_text(w, cx));
    assert_eq!(t.text(), "かabc\ndef\nghi");
    // 変換文字列なしの通知(Windows)は選択を消さない
    t.go((0, 0), (0, 3));
    t.commit(None, "");
    assert_eq!(t.text(), "かabc\ndef\nghi");
    // 範囲指定つきの確定(長押し入力・再変換)
    t.commit(Some(1..2), "á");
    assert_eq!(t.text(), "かábc\ndef\nghi");
    // 未確定文字列の一部だけの差し替え
    t.go((1, 0), (1, 0));
    t.mark(None, "かきく", None);
    t.mark(Some(1..2), "ん", None);
    assert_eq!(t.marked(), Some(0..3));
    t.commit(None, "かんく");
    assert_eq!(t.text(), "かábc\nかんくdef\nghi");
    // 複数行の選択を置き換える(IME からはキャレット行の分だけ見える)
    t.go((0, 0), (2, 1));
    let r = t.v.update_in(t.cx, |v, w, cx| v.selected_text_range(false, w, cx).unwrap().range);
    t.commit(Some(r), "Z");
    assert_eq!(t.text(), "Zhi");
}

#[gpui::test]
fn keys_edit_and_save(cx: &mut TestAppContext) {
    let mut t = open("one\r\ntwo\r\nthree", cx);
    t.cx.simulate_keystrokes("down end enter");
    t.cx.simulate_input("x");
    assert_eq!(t.text(), "one\r\ntwo\r\nx\r\nthree");
    t.cx.simulate_keystrokes("backspace backspace");
    assert_eq!((t.text().as_str(), t.caret()), ("one\r\ntwo\r\nthree", (1, 3)));
    t.cx.simulate_keystrokes(&"shift-up secondary-c right secondary-v".replace("secondary", cmd!()));
    assert_eq!(t.text(), "one\r\ntwo\r\ntwo\r\nthree");
    t.cx.simulate_keystrokes(&"secondary-s".replace("secondary", cmd!()));
    assert_eq!(std::fs::read_to_string(&t.path).unwrap(), "one\r\ntwo\r\ntwo\r\nthree");
    assert!(t.v.read_with(t.cx, |v, _| !v.dirty));
}

#[gpui::test]
fn scroll_keeps_caret_visible(cx: &mut TestAppContext) {
    let t = open(&"line\n".repeat(100_000), cx);
    t.cx.simulate_keystrokes(&"secondary-end".replace("secondary", cmd!()));
    t.v.read_with(t.cx, |v, _| {
        assert_eq!(v.caret, (100_000, 0));
        assert_eq!(v.painted.rows.last().unwrap().line, 100_000);
        assert!(v.painted.rows.len() < 200);
    });
    t.cx.simulate_keystrokes(&"secondary-home".replace("secondary", cmd!()));
    t.v.read_with(t.cx, |v, _| assert_eq!(v.painted.rows[0].line, 0));
}

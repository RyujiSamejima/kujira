use kujira_core::codec::{decode_all, TextEncoder};
use kujira_core::scan::JIS_ESC;
use kujira_core::*;
use std::io::Write;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn tokens(e: Encoding) -> &'static [&'static str] {
    match e {
        Encoding::ShiftJis | Encoding::EucJp | Encoding::Iso2022Jp => {
            &["a", "b", "あ", "漢", " ", "\n", "\r\n", "\r", "カ"]
        }
        _ => &["a", "b", "あ", "漢", "😀", " ", "\n", "\r\n", "\r"],
    }
}

fn gen_text(r: &mut Rng, e: Encoding, n: usize) -> String {
    let t = tokens(e);
    (0..n).map(|_| t[r.below(t.len() as u64) as usize]).collect()
}

fn encode(e: Encoding, s: &str) -> Vec<u8> {
    let mut v = Vec::new();
    let mut enc = TextEncoder::new(e);
    enc.encode(s, &mut v);
    assert_eq!(enc.unmappable, 0);
    v
}

/// 素朴な参照実装: 単位ごとに見て行に分け、JIS 状態を追跡しつつ各行をデコード。
fn naive_lines(e: Encoding, b: &[u8]) -> Vec<Line> {
    let u = e.unit();
    let val = |i: usize| -> u32 {
        let c = &b[i..i + u];
        match e {
            Encoding::Utf16Le => u16::from_le_bytes([c[0], c[1]]) as u32,
            Encoding::Utf16Be => u16::from_be_bytes([c[0], c[1]]) as u32,
            Encoding::Utf32Le => u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
            Encoding::Utf32Be => u32::from_be_bytes([c[0], c[1], c[2], c[3]]),
            _ => c[0] as u32,
        }
    };
    let mut out = Vec::new();
    let (mut start, mut st, mut cur) = (0usize, 0u8, 0u8);
    let mut i = 0;
    let n = b.len() - b.len() % u;
    while i < n {
        if e == Encoding::Iso2022Jp && b[i] == 0x1b
            && let Some(k) = JIS_ESC.iter().position(|s| b[i..].starts_with(s)) {
                cur = k as u8;
                i += JIS_ESC[k].len();
                continue;
            }
        let v = val(i);
        if v == 0x0A || v == 0x0D {
            let (t, next) = if v == 0x0A {
                (Term::Lf, i + u)
            } else if i + 2 * u <= n && val(i + u) == 0x0A {
                (Term::CrLf, i + 2 * u)
            } else {
                (Term::Cr, i + u)
            };
            out.push(Line { text: decode_all(e, st, &b[start..i]), term: t });
            start = next;
            st = cur;
            i = next;
        } else {
            i += u;
        }
    }
    out.push(Line { text: decode_all(e, st, &b[start..]), term: Term::None });
    out
}

fn write_tmp(b: &[u8]) -> tempfile::NamedTempFile {
    let mut f = tempfile::NamedTempFile::new().unwrap();
    f.write_all(b).unwrap();
    f.flush().unwrap();
    f
}

fn small_opts(k: u64, seg: usize, chunk: usize, enc: Encoding) -> DocOptions {
    DocOptions {
        encoding: Some(enc),
        index: IndexConfig { k, seg, chunk, release_pages: true },
        add_cache: 7,
    }
}

fn all_lines(d: &Document) -> Vec<Line> {
    d.lines(0, d.line_count())
}

/// 塊サイズ・チェックポイント間隔・読み込みチャンクを極小にして境界を総当たり。
#[test]
fn index_and_identity_small_blocks() {
    let mut r = Rng(0x9e3779b97f4a7c15);
    for e in Encoding::ALL {
        for case in 0..12 {
            let n = [0, 1, 2, 3, 10, 40][case % 6];
            let mut text = gen_text(&mut r, e, n);
            if case % 3 == 0 {
                text.push('\r');
            }
            for bom in [false, true] {
                if bom && e.bom().is_empty() {
                    continue;
                }
                let mut bytes = if bom { e.bom().to_vec() } else { vec![] };
                let body = encode(e, &text);
                bytes.extend_from_slice(&body);
                let expect = naive_lines(e, &body);
                let f = write_tmp(&bytes);
                for (k, seg) in [(1, 1), (2, 2), (3, 3), (2, 3), (64, 65536)] {
                    for chunk in [1, 2, 3, 5, 7, 4096] {
                        let d = Document::open(f.path(), small_opts(k, seg, chunk, e)).unwrap();
                        d.wait_indexed();
                        let got = all_lines(&d);
                        assert_eq!(got, expect, "{e:?} bom={bom} k={k} seg={seg} chunk={chunk} text={text:?}");
                        // 任意位置からの部分取得
                        for from in 0..d.line_count() {
                            let part = d.lines(from, 2);
                            let mut exp: Vec<Line> = expect[from as usize..].iter().take(2).cloned().collect();
                            if from as usize + exp.len() < expect.len() {
                                // 途中で切った場合も最終行以外は行末を保持
                            } else if let Some(l) = exp.last_mut() {
                                l.term = Term::None;
                            }
                            assert_eq!(part, exp);
                        }
                        // 無編集保存はバイト一致
                        let mut out = Vec::new();
                        let rep = d.save_to(&mut out, d.default_save_options()).unwrap();
                        assert_eq!(out, bytes, "identity {e:?} bom={bom} k={k} chunk={chunk}");
                        assert_eq!(rep.raw_bytes as usize, body.len());
                    }
                }
            }
        }
    }
}

/// ISO-2022-JP: 改行をまたいで JIS X 0208 状態が続く(行頭状態をチェックポイントに保存できているか)。
#[test]
fn jis_state_across_lines() {
    let bytes = b"\x1b$B\x30\x21\n\x30\x22\n\x30\x23\x1b(B\nabc\n\x1b$B\x30\x24\r\n\x30\x25";
    let expect = naive_lines(Encoding::Iso2022Jp, bytes);
    assert_eq!(expect[1].text, "唖");
    let f = write_tmp(bytes);
    for k in 1..4 {
        for chunk in 1..6 {
            let d = Document::open(f.path(), small_opts(k, 2, chunk, Encoding::Iso2022Jp)).unwrap();
            d.wait_indexed();
            assert_eq!(all_lines(&d), expect);
            let mut out = Vec::new();
            d.save_to(&mut out, d.default_save_options()).unwrap();
            assert_eq!(&out, bytes);
        }
    }
    // 途中の行を編集 → 保存 → 読み直しで内容一致
    let mut d = Document::open(f.path(), small_opts(2, 2, 3, Encoding::Iso2022Jp)).unwrap();
    d.insert(3, 1, "X").unwrap();
    let mut model = expect.clone();
    model[3].text.insert(1, 'X');
    let mut out = Vec::new();
    d.save_to(&mut out, d.default_save_options()).unwrap();
    assert_eq!(naive_lines(Encoding::Iso2022Jp, &out), model);
}

fn model_replace(m: &mut Vec<Line>, l0: usize, c0: usize, l1: usize, c1: usize, text: &str) {
    let is_last = l1 + 1 == m.len();
    let tail = if is_last { Term::None } else { m[l1].term };
    let s = format!("{}{}{}", &m[l0].text[..c0], text, &m[l1].text[c1..]);
    let mut new = Vec::new();
    let mut cur = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\n' => new.push(Line { text: std::mem::take(&mut cur), term: Term::Lf }),
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                    new.push(Line { text: std::mem::take(&mut cur), term: Term::CrLf });
                } else {
                    new.push(Line { text: std::mem::take(&mut cur), term: Term::Cr });
                }
            }
            c => cur.push(c),
        }
    }
    new.push(Line { text: cur, term: tail });
    m.splice(l0..=l1, new);
}

fn model_text(m: &[Line]) -> String {
    m.iter().map(|l| format!("{}{}", l.text, l.term.as_str())).collect()
}

fn rand_pos(r: &mut Rng, m: &[Line]) -> (usize, usize) {
    let l = r.below(m.len() as u64) as usize;
    let t = &m[l].text;
    let cs: Vec<usize> = t.char_indices().map(|(i, _)| i).chain([t.len()]).collect();
    (l, cs[r.below(cs.len() as u64) as usize])
}

/// ランダム編集を素朴なモデルと突き合わせ。追加バッファのキャッシュを7バイトにして
/// 吐き出し(一時ファイルへの書き出し)をまたいだ Undo/Redo を確認。
#[test]
fn random_edits_undo_redo_across_flush() {
    let mut r = Rng(12345);
    for e in [Encoding::Utf8, Encoding::ShiftJis, Encoding::Utf16Be, Encoding::Iso2022Jp, Encoding::Utf32Le] {
        for round in 0..6 {
            let text = gen_text(&mut r, e, 30 + round * 7);
            let body = encode(e, &text);
            let f = write_tmp(&body);
            let (k, seg) = [(1, 1), (2, 2), (3, 3)][round % 3];
            let mut d = Document::open(f.path(), small_opts(k, seg, 3, e)).unwrap();
            d.wait_indexed();
            let orig = naive_lines(e, &body);
            let mut m = orig.clone();
            let mut history = vec![m.clone()];
            for step in 0..60 {
                let (mut a, mut b) = (rand_pos(&mut r, &m), rand_pos(&mut r, &m));
                if b < a {
                    std::mem::swap(&mut a, &mut b);
                }
                let nins = r.below(4) as usize;
                let ins = gen_text(&mut r, e, nins);
                d.replace(a.0 as u64, a.1, b.0 as u64, b.1, &ins).unwrap();
                model_replace(&mut m, a.0, a.1, b.0, b.1, &ins);
                assert_eq!(all_lines(&d), m, "{e:?} step {step}");
                history.push(m.clone());
                // ときどき undo/redo
                if r.below(5) == 0 {
                    d.undo();
                    assert_eq!(all_lines(&d), history[history.len() - 2]);
                    d.redo();
                    assert_eq!(all_lines(&d), m);
                }
            }
            assert!(d.add_flush_count() > 0, "吐き出しが起きていない");
            assert_eq!(d.text(), model_text(&m));
            // 保存(同じエンコーディング)→ 読み直し
            let mut out = Vec::new();
            d.save_to(&mut out, d.default_save_options()).unwrap();
            assert_eq!(naive_lines(e, &out), m);
            // 全部 undo → 元どおり、無編集保存と同じバイト列
            let mut i = history.len() - 1;
            while d.undo().is_some() {
                i -= 1;
                assert_eq!(all_lines(&d), history[i]);
            }
            assert_eq!(all_lines(&d), orig);
            let mut out = Vec::new();
            d.save_to(&mut out, d.default_save_options()).unwrap();
            assert_eq!(out, body);
            // 全部 redo
            while d.redo().is_some() {}
            assert_eq!(all_lines(&d), m);
        }
    }
}

/// エンコーディング・BOM・改行コードを変えて保存。
#[test]
fn save_conversions() {
    let mut r = Rng(777);
    for from in Encoding::ALL {
        let text = gen_text(&mut r, Encoding::ShiftJis, 80);
        let body = encode(from, &text);
        let f = write_tmp(&body);
        let mut d = Document::open(f.path(), small_opts(2, 3, 5, from)).unwrap();
        d.insert(0, 0, "先頭\r\n").unwrap();
        let mut m = naive_lines(from, &body);
        model_replace(&mut m, 0, 0, 0, 0, "先頭\r\n");
        for to in Encoding::ALL {
            for (nl, t) in [(NewlineMode::Keep, None), (NewlineMode::Lf, Some(Term::Lf)), (NewlineMode::CrLf, Some(Term::CrLf))] {
                for bom in [false, true] {
                    if bom && to.bom().is_empty() {
                        continue;
                    }
                    let mut out = Vec::new();
                    let rep = d.save_to(&mut out, SaveOptions { encoding: to, bom, newline: nl }).unwrap();
                    assert_eq!(rep.unmappable, 0);
                    let body = if bom {
                        assert!(out.starts_with(to.bom()));
                        &out[to.bom().len()..]
                    } else {
                        &out[..]
                    };
                    let got = naive_lines(to, body);
                    let mut exp = m.clone();
                    if let Some(t) = t {
                        let n = exp.len();
                        for l in &mut exp[..n - 1] {
                            l.term = t;
                        }
                    }
                    assert_eq!(got, exp, "{from:?} -> {to:?} {nl:?} bom={bom}");
                }
            }
        }
    }
}

#[test]
fn unmappable_is_counted() {
    let f = write_tmp("a😀b".as_bytes());
    let d = Document::open(f.path(), DocOptions::default()).unwrap();
    let mut out = Vec::new();
    let rep = d.save_to(&mut out, SaveOptions { encoding: Encoding::ShiftJis, bom: false, newline: NewlineMode::Keep }).unwrap();
    assert_eq!(rep.unmappable, 1);
    assert_eq!(out, b"a?b");
}

/// stdin ストリーム: 任意の位置で分割して流し込む(CRLF の分断、UTF-16 の奇数バイト分断を含む)。
#[test]
fn stream_random_splits() {
    let mut r = Rng(4242);
    for e in [Encoding::Utf8, Encoding::Utf16Le, Encoding::ShiftJis, Encoding::Iso2022Jp, Encoding::Utf32Be] {
        for _ in 0..20 {
            let text = gen_text(&mut r, e, 60);
            let body = encode(e, &text);
            let expect = naive_lines(e, &body);
            let opts = small_opts(2, 2, 3, e);
            let (d, w) = Document::from_stream(e, opts).unwrap();
            let mut pos = 0;
            while pos < body.len() {
                let n = (r.below(9) as usize + 1).min(body.len() - pos);
                w.write(&body[pos..pos + n]).unwrap();
                pos += n;
                // 確定した行は正しい
                let got = all_lines(&d);
                let stable = got.len() - 1;
                assert_eq!(&got[..stable], &expect[..stable]);
            }
            w.finish();
            assert_eq!(all_lines(&d), expect);
            let mut out = Vec::new();
            d.save_to(&mut out, d.default_save_options()).unwrap();
            assert_eq!(out, body);
        }
    }
}

/// ストリーム中に確定行を編集し、その後も流し込みが続く。
#[test]
fn stream_edit_while_growing() {
    let (mut d, w) = Document::from_stream(Encoding::Utf8, small_opts(2, 2, 3, Encoding::Utf8)).unwrap();
    w.write(b"l0\nl1\nl2\npart").unwrap();
    assert!(matches!(d.insert(3, 0, "x"), Err(EditError::NotStable)));
    d.insert(1, 2, "!").unwrap();
    w.write(b"ial\nl4\n").unwrap();
    w.write(b"l5").unwrap();
    w.finish();
    assert_eq!(d.text(), "l0\nl1!\nl2\npartial\nl4\nl5");
    d.undo();
    assert_eq!(d.text(), "l0\nl1\nl2\npartial\nl4\nl5");
    d.insert(5, 2, "END").unwrap();
    assert_eq!(d.text(), "l0\nl1\nl2\npartial\nl4\nl5END");
}

#[test]
fn detect_encodings() {
    use kujira_core::encoding::detect;
    let s = "日本語のテキストです。\r\nこんにちは、世界。漢字とかなカナ。\r\n";
    for e in Encoding::ALL {
        let b = encode(e, s);
        let (got, _) = detect(&b);
        assert_eq!(got, e, "detect {e:?}");
        let mut with_bom = e.bom().to_vec();
        if !with_bom.is_empty() {
            with_bom.extend_from_slice(&b);
            assert_eq!(detect(&with_bom), (e, e.bom().len()));
        }
    }
}

/// 構築中(別スレッド)でも先頭付近は読めて、編集は確定を待つ。
#[test]
fn edit_while_indexing() {
    let mut s = String::new();
    for i in 0..200_000 {
        s.push_str(&format!("line {i}\n"));
    }
    let f = write_tmp(s.as_bytes());
    let mut d = Document::open(f.path(), DocOptions { index: IndexConfig { chunk: 4096, ..Default::default() }, ..Default::default() }).unwrap();
    d.insert(150_000, 0, ">").unwrap();
    assert_eq!(d.line(150_000).unwrap().text, ">line 150000");
    d.wait_indexed();
    assert_eq!(d.line_count(), 200_001);
    assert_eq!(d.line(199_999).unwrap().text, "line 199999");
}

/// 構築スレッドと編集の競合: 開いた直後(索引が伸びている最中)に編集する。
#[test]
fn race_edit_during_index_build() {
    let mut r = Rng(99);
    for iter in 0..200 {
        let e = Encoding::ALL[iter % 8];
        let text = gen_text(&mut r, Encoding::ShiftJis, 200);
        let body = encode(e, &text);
        let f = write_tmp(&body);
        let mut m = naive_lines(e, &body);
        let mut d = Document::open(f.path(), small_opts(2, 2, 1 + iter % 4, e)).unwrap();
        for _ in 0..5 {
            let l = r.below(m.len() as u64) as usize;
            d.insert(l as u64, 0, "Z").unwrap();
            model_replace(&mut m, l, 0, l, 0, "Z");
        }
        d.wait_indexed();
        assert_eq!(all_lines(&d), m, "iter {iter}");
    }
}

//! kujira サンプル(GPUI 版): エディタ兼ログビューア。WebView を使わない。
//!
//!   kujira-gpui <file>                       編集
//!   some-command | kujira-gpui [--enc E]     標準入力を末尾追従で表示(読み取り専用)
//!   --ime-log                                IME から届いたイベントを stderr へ出す

mod row;
mod view;

use gpui::{App, Bounds, Focusable, WindowBounds, WindowOptions, prelude::*, px, size};
use kujira_core::{DocOptions, Document, Encoding};
use std::io::{IsTerminal, Read};
use std::path::PathBuf;

fn usage() -> ! {
    eprintln!("usage: kujira-gpui [--enc E] [--ime-log] <file>\n       some-command | kujira-gpui [--enc E]");
    std::process::exit(2);
}

fn open_stdin(enc: Option<Encoding>, opts: DocOptions) -> std::io::Result<Document> {
    let (doc, w) = Document::from_stream(enc.unwrap_or(Encoding::Utf8), opts)?;
    std::thread::Builder::new().name("stdin".into()).spawn(move || {
        let mut buf = vec![0u8; 64 << 10];
        let mut r = std::io::stdin().lock();
        while let Ok(n @ 1..) = r.read(&mut buf) {
            if w.write(&buf[..n]).is_err() {
                break;
            }
        }
        w.finish();
    })?;
    Ok(doc)
}

fn main() {
    let (mut enc, mut path, mut ime_log) = (None, None, false);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--enc" => enc = Some(args.next().and_then(|e| Encoding::from_name(&e)).unwrap_or_else(|| usage())),
            "--ime-log" => ime_log = true,
            _ if a.starts_with("--") => usage(),
            _ => path = Some(PathBuf::from(a)),
        }
    }
    let opts = DocOptions { encoding: enc, ..Default::default() };
    let doc = match &path {
        Some(p) => Document::open(p, opts),
        None if std::io::stdin().is_terminal() => usage(),
        None => open_stdin(enc, opts),
    };
    let doc = doc.unwrap_or_else(|e| {
        eprintln!("開けません: {e}");
        std::process::exit(1);
    });

    gpui_platform::application().run(move |cx: &mut App| {
        view::bind_keys(cx);
        cx.on_action(|_: &view::Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(960.), px(640.)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let opening = cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| view::EditorView::new(doc, path, ime_log, cx));
            window.focus(&view.focus_handle(cx), cx);
            view
        });
        cx.spawn(async move |cx| match opening.await {
            Ok(_) => cx.update(|cx| cx.activate(true)),
            Err(e) => {
                eprintln!("ウィンドウを開けません: {e:#}");
                std::process::exit(1);
            }
        })
        .detach();
    });
}

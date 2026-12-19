//! kujira サンプル: ログビューア。
//!
//!   some-command | kujira-logview [--enc shift_jis] [--interval-ms 100]
//!   kujira-logview <file>
//!
//! 標準入力を kujira-core のストリーム(末尾に伸びる文書)へ流し込み、
//! 行数が増えたら最大 1000/interval-ms 回/秒(既定 10 回)だけ "grew" イベントをフロントへ送る。
//! フロントは表示窓(見えている行)だけを `view` で取りに来る。

use kujira_core::{DocOptions, Document, Encoding};
use serde::Serialize;
use std::io::{IsTerminal, Read};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{Emitter, State};

struct App {
    doc: Arc<Mutex<Document>>,
    source: String,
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
    source: String,
    encoding: &'static str,
    rss: Option<u64>,
}

#[tauri::command]
fn view(app: State<App>, first: u64, n: u64) -> View {
    let d = app.doc.lock().unwrap();
    let n = n.min(1000);
    let lines = d.lines(first, n).into_iter().map(|l| l.text).collect();
    View { first, lines, total: d.line_count(), done: d.is_indexed() }
}

#[tauri::command]
fn info(app: State<App>) -> Info {
    let d = app.doc.lock().unwrap();
    Info {
        source: app.source.clone(),
        encoding: d.encoding().name(),
        rss: kujira_core::sys::current_rss().map(|r| r.0).or(Some(kujira_core::sys::usage().max_rss)),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut enc = None;
    let mut file = None;
    let mut interval_ms = 100u64;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--enc" => enc = it.next().and_then(|e| Encoding::from_name(e)),
            "--interval-ms" => interval_ms = it.next().and_then(|v| v.parse().ok()).unwrap_or(100).max(10),
            _ => file = Some(a.clone()),
        }
    }
    let opts = DocOptions { encoding: enc, ..Default::default() };

    let (doc, source) = if let Some(f) = file {
        (Document::open(&f, opts).expect("open"), f)
    } else {
        let stdin = std::io::stdin();
        if stdin.is_terminal() {
            eprintln!("usage: some-command | kujira-logview [--enc E]   or   kujira-logview <file>");
            std::process::exit(2);
        }
        let (d, w) = Document::from_stream(enc.unwrap_or(Encoding::Utf8), opts).expect("stream");
        std::thread::Builder::new()
            .name("stdin".into())
            .spawn(move || {
                let mut buf = vec![0u8; 64 << 10];
                let mut r = stdin.lock();
                loop {
                    match r.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if w.write(&buf[..n]).is_err() {
                                break;
                            }
                        }
                    }
                }
                w.finish();
            })
            .unwrap();
        (d, "stdin".to_string())
    };
    let doc = Arc::new(Mutex::new(doc));
    let doc2 = doc.clone();

    tauri::Builder::default()
        .manage(App { doc, source })
        .invoke_handler(tauri::generate_handler![view, info])
        .setup(move |app| {
            let h = app.handle().clone();
            // 行数 or 状態が変わった時だけ通知(最大 20Hz)。ポーリングはこの1スレッドのみ。
            std::thread::Builder::new().name("notify".into()).spawn(move || {
                let mut last = (u64::MAX, false);
                loop {
                    std::thread::sleep(Duration::from_millis(interval_ms));
                    let now = {
                        let d = doc2.lock().unwrap();
                        (d.line_count(), d.is_indexed())
                    };
                    if now != last {
                        last = now;
                        let _ = h.emit("grew", now.0);
                    }
                }
            })?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("tauri");
}

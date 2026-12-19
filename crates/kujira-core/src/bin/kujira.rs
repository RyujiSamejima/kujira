//! kujira CLI: 動作確認とベンチ。
use kujira_core::sys::{current_rss, usage};
use kujira_core::*;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

const HELP: &str = "kujira <command>
  info  FILE [--enc E] [--no-release]        インデックス構築時間・行数・メモリ
  view  FILE LINE [N] [--enc E]               行を表示
  edit  FILE -o OUT [--enc E] [--save-enc E] [--nl keep|lf|crlf|cr] [--bom|--no-bom] OP...
        OP = ins:L:C:TEXT | del:L0:C0:L1:C1 | undo | redo   (TEXT は \\n \\r \\t 可, C は UTF-8 バイト位置)
  tail  [--enc E] [--cache-mb N] [--print N] stdin を末尾追加で読み続け、毎秒統計を stderr へ
  bench gen OUT SIZE_MB                       logcat 風のテストファイルを生成
  bench index FILE [--no-release]             索引構築スループットとメモリ
  bench random FILE [--n N]                   ランダム位置の100行デコード時間
  bench edit FILE [--n N]                     ランダム1文字挿入 → 全Undo → 保存
  bench loggen [--rate LINES_PER_SEC] [--secs S]  logcat 風の行を一定レートで stdout へ";

struct Args {
    pos: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse() -> Args {
        let mut pos = vec![];
        let mut flags = vec![];
        let mut it = std::env::args().skip(1).peekable();
        while let Some(a) = it.next() {
            if let Some(f) = a.strip_prefix("--") {
                let takes = matches!(f, "enc" | "save-enc" | "nl" | "cache-mb" | "print" | "n" | "rate" | "secs");
                flags.push((f.to_string(), if takes { it.next() } else { None }));
            } else if a == "-o" {
                flags.push(("o".into(), it.next()));
            } else {
                pos.push(a);
            }
        }
        Args { pos, flags }
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.flags.iter().find(|f| f.0 == k).and_then(|f| f.1.as_deref())
    }
    fn has(&self, k: &str) -> bool {
        self.flags.iter().any(|f| f.0 == k)
    }
    fn num(&self, k: &str, d: u64) -> u64 {
        self.get(k).and_then(|v| v.parse().ok()).unwrap_or(d)
    }
    fn enc(&self, k: &str) -> Option<Encoding> {
        self.get(k).map(|e| Encoding::from_name(e).unwrap_or_else(|| die(&format!("unknown encoding {e}"))))
    }
}

fn die(m: &str) -> ! {
    eprintln!("{m}");
    std::process::exit(2)
}

fn mb(b: u64) -> String {
    format!("{:.1}MB", b as f64 / 1048576.0)
}

fn mem_line() -> String {
    let u = usage();
    match current_rss() {
        Some((rss, anon)) => format!("rss={} anon={} maxrss={}", mb(rss), mb(anon), mb(u.max_rss)),
        None => format!("maxrss={}", mb(u.max_rss)),
    }
}

fn open(a: &Args, path: &str) -> Document {
    let opts = DocOptions {
        encoding: a.enc("enc"),
        index: IndexConfig { release_pages: !a.has("no-release"), ..Default::default() },
        ..Default::default()
    };
    Document::open(path, opts).unwrap_or_else(|e| die(&format!("{path}: {e}")))
}

fn unescape(s: &str) -> String {
    s.replace("\\n", "\n").replace("\\r", "\r").replace("\\t", "\t")
}

fn main() {
    let a = Args::parse();
    let cmd = a.pos.first().map(|s| s.as_str()).unwrap_or("");
    match cmd {
        "info" => info(&a, a.pos.get(1).unwrap_or_else(|| die(HELP))),
        "view" => {
            let d = open(&a, a.pos.get(1).unwrap_or_else(|| die(HELP)));
            let l: u64 = a.pos.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
            let n: u64 = a.pos.get(3).and_then(|s| s.parse().ok()).unwrap_or(20);
            d.orig().wait_stable(l + n);
            let mut out = std::io::stdout().lock();
            for (i, line) in d.lines(l, n).iter().enumerate() {
                let _ = writeln!(out, "{:>8} {:?} {}", l + i as u64, line.term, line.text);
            }
        }
        "edit" => edit(&a),
        "tail" => tail(&a),
        "bench" => match a.pos.get(1).map(|s| s.as_str()) {
            Some("gen") => gen_file(&a),
            Some("index") => info(&a, a.pos.get(2).unwrap_or_else(|| die(HELP))),
            Some("random") => bench_random(&a),
            Some("edit") => bench_edit(&a),
            Some("loggen") => loggen(&a),
            _ => die(HELP),
        },
        _ => die(HELP),
    }
}

fn info(a: &Args, path: &str) {
    let t = Instant::now();
    let d = open(a, path);
    let t_open = t.elapsed();
    d.orig().wait_stable(100);
    let first = d.lines(0, 100).len();
    let t_first = t.elapsed();
    d.wait_indexed();
    let el = t.elapsed();
    let len = d.orig().len();
    println!("file      {path}");
    println!("encoding  {} bom={}", d.encoding().name(), d.has_bom());
    println!("size      {} ({len} bytes)", mb(len));
    println!("lines     {}", d.line_count());
    println!("open      {:?} / first {first} lines {:?}", t_open, t_first);
    println!("indexed   {:?}  ({:.2} GB/s)", el, len as f64 / el.as_secs_f64() / 1e9);
    println!("index mem {}", mb(d.orig().index_heap_bytes() as u64));
    println!("memory    {}", mem_line());
}

fn edit(a: &Args) {
    let path = a.pos.get(1).unwrap_or_else(|| die(HELP));
    let out = a.get("o").unwrap_or_else(|| die("-o OUT が必要"));
    let mut d = open(a, path);
    for op in &a.pos[2..] {
        let r = if op == "undo" {
            d.undo().map(|_| ()).ok_or("nothing to undo".to_string())
        } else if op == "redo" {
            d.redo().map(|_| ()).ok_or("nothing to redo".to_string())
        } else if let Some(rest) = op.strip_prefix("ins:") {
            let mut p = rest.splitn(3, ':');
            let l = p.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| die(op));
            let c = p.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| die(op));
            let t = unescape(p.next().unwrap_or(""));
            d.insert(l, c, &t).map(|_| ()).map_err(|e| e.to_string())
        } else if let Some(rest) = op.strip_prefix("del:") {
            let v: Vec<usize> = rest.split(':').map(|x| x.parse().unwrap_or_else(|_| die(op))).collect();
            if v.len() != 4 {
                die(op)
            }
            d.delete(v[0] as u64, v[1], v[2] as u64, v[3]).map(|_| ()).map_err(|e| e.to_string())
        } else {
            die(&format!("unknown op {op}"))
        };
        if let Err(e) = r {
            die(&format!("{op}: {e}"));
        }
    }
    let mut so = d.default_save_options();
    if let Some(e) = a.enc("save-enc") {
        so.encoding = e;
        so.bom = !e.bom().is_empty() && d.has_bom();
    }
    if a.has("bom") {
        so.bom = true;
    }
    if a.has("no-bom") {
        so.bom = false;
    }
    if let Some(nl) = a.get("nl") {
        so.newline = match nl {
            "keep" => NewlineMode::Keep,
            "lf" => NewlineMode::Lf,
            "crlf" => NewlineMode::CrLf,
            "cr" => NewlineMode::Cr,
            _ => die("--nl keep|lf|crlf|cr"),
        };
    }
    let t = Instant::now();
    let rep = d.save(out, so).unwrap_or_else(|e| die(&format!("save: {e}")));
    eprintln!(
        "saved {} in {:?}: {} ({} raw copy), unmappable={}  pieces={}",
        out,
        t.elapsed(),
        mb(rep.bytes),
        mb(rep.raw_bytes),
        rep.unmappable,
        d.pieces().len()
    );
}

fn tail(a: &Args) {
    let enc = a.enc("enc").unwrap_or(Encoding::Utf8);
    let opts = DocOptions { add_cache: (a.num("cache-mb", 64) << 20) as usize, ..Default::default() };
    let (d, w) = Document::from_stream(enc, opts).unwrap();
    let reader = std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = vec![0u8; 64 << 10];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => w.write(&buf[..n]).unwrap(),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => die(&e.to_string()),
            }
        }
        w.finish();
    });
    // 画面の代わり: 10Hz で行数が変わったら末尾 50 行をデコード
    let mut last_lines = 0;
    let mut tick = Instant::now();
    let mut cpu0 = usage().cpu_secs;
    let t0 = Instant::now();
    let mut decoded = 0usize;
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let n = d.line_count();
        if n != last_lines {
            decoded += d.lines(n.saturating_sub(50), 50).iter().map(|l| l.text.len()).sum::<usize>();
            last_lines = n;
        }
        let done = reader.is_finished();
        if tick.elapsed() >= Duration::from_secs(1) || done {
            let cpu = usage().cpu_secs;
            let el = tick.elapsed().as_secs_f64();
            eprintln!(
                "[{:>6.1}s] lines={} bytes={} cpu={:.2}% {}",
                t0.elapsed().as_secs_f64(),
                n,
                mb(d.stream_len()),
                (cpu - cpu0) / el * 100.0,
                mem_line()
            );
            cpu0 = cpu;
            tick = Instant::now();
        }
        if done {
            break;
        }
    }
    let _ = decoded;
    if let Some(n) = a.get("print").and_then(|v| v.parse::<u64>().ok()) {
        let lc = d.line_count();
        for l in d.lines(lc.saturating_sub(n), n) {
            println!("{}", l.text);
        }
    }
    let u = usage();
    eprintln!("total cpu {:.2}s over {:.1}s ({:.2}%)", u.cpu_secs, t0.elapsed().as_secs_f64(), u.cpu_secs / t0.elapsed().as_secs_f64() * 100.0);
}

struct LogGen {
    seq: u64,
    rng: u64,
}
impl LogGen {
    fn line(&mut self, out: &mut Vec<u8>) {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let r = self.rng;
        let lv = b"VDIWE"[(r % 5) as usize] as char;
        let tags = ["ActivityManager", "chatty", "SurfaceFlinger", "WifiService", "AudioFlinger", "MyApp"];
        let s = self.seq;
        let _ = writeln!(
            out,
            "12-17 {:02}:{:02}:{:02}.{:03}  {:>5}  {:>5} {} {}: seq={} value={} message {}",
            (s / 3_600_000) % 24,
            (s / 60_000) % 60,
            (s / 1000) % 60,
            s % 1000,
            1000 + r % 3000,
            1000 + (r >> 12) % 9000,
            lv,
            tags[((r >> 20) % 6) as usize],
            s,
            r >> 40,
            "x".repeat(((r >> 30) % 80) as usize)
        );
        self.seq += 1;
    }
}

fn gen_file(a: &Args) {
    let out = a.pos.get(2).unwrap_or_else(|| die(HELP));
    let size: u64 = a.pos.get(3).and_then(|s| s.parse().ok()).unwrap_or(100) << 20;
    let mut f = std::io::BufWriter::new(std::fs::File::create(out).unwrap());
    let mut g = LogGen { seq: 0, rng: 0x1234567 };
    let mut buf = Vec::new();
    let mut written = 0u64;
    while written < size {
        buf.clear();
        for _ in 0..1000 {
            g.line(&mut buf);
        }
        f.write_all(&buf).unwrap();
        written += buf.len() as u64;
    }
    eprintln!("wrote {} ({} lines)", mb(written), g.seq);
}

fn loggen(a: &Args) {
    let rate = a.num("rate", 1000);
    let secs = a.num("secs", 10);
    let mut g = LogGen { seq: 0, rng: 0x9876543 };
    let mut out = std::io::stdout().lock();
    let t0 = Instant::now();
    let mut buf = Vec::new();
    // 10ms ごとにまとめて出す
    while t0.elapsed() < Duration::from_secs(secs) {
        let due = (t0.elapsed().as_secs_f64() * rate as f64) as u64;
        buf.clear();
        while g.seq < due {
            g.line(&mut buf);
        }
        if !buf.is_empty() && out.write_all(&buf).and_then(|_| out.flush()).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn xorshift(x: &mut u64) -> u64 {
    *x ^= *x << 13;
    *x ^= *x >> 7;
    *x ^= *x << 17;
    *x
}

fn bench_random(a: &Args) {
    let d = open(a, a.pos.get(2).unwrap_or_else(|| die(HELP)));
    d.wait_indexed();
    let n = a.num("n", 10000);
    let lc = d.line_count();
    let mut r = 0x5555u64;
    let t = Instant::now();
    let mut bytes = 0usize;
    for _ in 0..n {
        let l = xorshift(&mut r) % lc;
        bytes += d.lines(l, 100).iter().map(|l| l.text.len()).sum::<usize>();
    }
    let el = t.elapsed();
    println!("{n} random 100-line windows: {:.1} µs/window ({} decoded)", el.as_secs_f64() * 1e6 / n as f64, mb(bytes as u64));
    println!("memory    {}", mem_line());
}

fn bench_edit(a: &Args) {
    let mut d = open(a, a.pos.get(2).unwrap_or_else(|| die(HELP)));
    d.wait_indexed();
    let n = a.num("n", 10000);
    let lc = d.line_count();
    let mut r = 0x7777u64;
    let t = Instant::now();
    for _ in 0..n {
        let l = xorshift(&mut r) % lc;
        d.insert(l, 0, "#").unwrap();
    }
    let te = t.elapsed();
    println!("{n} inserts: {:.1} µs/edit, pieces={}, add flushes={}", te.as_secs_f64() * 1e6 / n as f64, d.pieces().len(), d.add_flush_count());
    println!("memory    {}", mem_line());
    let t = Instant::now();
    let mut v = 0;
    for _ in 0..1000 {
        let l = xorshift(&mut r) % lc;
        v += d.lines(l, 100).len();
    }
    println!("1000 random 100-line windows after edits: {:.1} µs/window", t.elapsed().as_secs_f64() * 1e6 / 1000.0);
    let _ = v;
    let tmp = std::env::temp_dir().join("kujira-bench-save.out");
    let t = Instant::now();
    let rep = d.save(&tmp, d.default_save_options()).unwrap();
    println!("save (edited): {:?} {} raw={}", t.elapsed(), mb(rep.bytes), mb(rep.raw_bytes));
    let t = Instant::now();
    while d.undo().is_some() {}
    println!("undo all: {:?}", t.elapsed());
    let t = Instant::now();
    let rep = d.save(&tmp, d.default_save_options()).unwrap();
    println!("save (after undo, identity path): {:?} {}", t.elapsed(), mb(rep.bytes));
    let _ = std::fs::remove_file(&tmp);
    println!("memory    {}", mem_line());
}

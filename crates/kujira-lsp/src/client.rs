//! 最小限の LSP クライアント。言語サーバーを子プロセスで起動し、
//! 受信はスレッドで読んで [`LspEvent`] としてチャネルに流す。
//!
//! 未実装(枠のみ): 補完・セマンティックトークン・ホバー等のリクエスト/応答の型付け。
//! いまは `request` で任意メソッドを投げ、応答は `LspEvent::Response` で受ける。

use crate::position::PositionEncoding;
use crate::transport::{read_message, write_message};
use serde_json::{Value, json};
use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub command: String,
    pub args: Vec<String>,
    pub root: Option<PathBuf>,
}

#[derive(Debug)]
pub enum LspEvent {
    Response { id: i64, result: Result<Value, Value> },
    /// サーバーからの通知(textDocument/publishDiagnostics など)
    Notification { method: String, params: Value },
    /// サーバーからのリクエスト(workspace/configuration など)。いまは null を返している
    ServerRequest { method: String, params: Value },
    Exited,
}

pub struct LspClient {
    child: Child,
    tx: Arc<Mutex<BufWriter<ChildStdin>>>,
    next_id: AtomicI64,
    /// initialize の応答で決まる列の単位
    pub position_encoding: PositionEncoding,
}

impl LspClient {
    /// 起動して initialize/initialized まで済ませる(initialize 応答まで同期で待つ)。
    pub fn start(cfg: &ServerConfig) -> io::Result<(LspClient, Receiver<LspEvent>)> {
        let mut child = Command::new(&cfg.command)
            .args(&cfg.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let tx = Arc::new(Mutex::new(BufWriter::new(stdin)));
        let (etx, erx) = mpsc::channel();
        let tx2 = tx.clone();
        std::thread::Builder::new().name("kujira-lsp-read".into()).spawn(move || {
            let mut r = BufReader::new(stdout);
            while let Ok(Some(body)) = read_message(&mut r) {
                let Ok(v) = serde_json::from_slice::<Value>(&body) else { continue };
                let ev = classify(v, &tx2);
                if etx.send(ev).is_err() {
                    return;
                }
            }
            let _ = etx.send(LspEvent::Exited);
        })?;

        let mut c = LspClient { child, tx, next_id: AtomicI64::new(1), position_encoding: PositionEncoding::Utf16 };
        let root_uri = cfg.root.as_ref().map(|p| path_to_uri(p));
        let id = c.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": root_uri,
                "capabilities": {
                    "general": { "positionEncodings": ["utf-8", "utf-16"] },
                    "textDocument": {
                        "synchronization": { "didSave": true },
                        "publishDiagnostics": {},
                        "completion": {},
                        "semanticTokens": {
                            "requests": { "full": true, "range": true },
                            "tokenTypes": [], "tokenModifiers": [], "formats": ["relative"]
                        }
                    }
                }
            }),
        )?;
        // initialize 応答を待つ(それまでの通知は読み捨て)
        loop {
            match erx.recv() {
                Ok(LspEvent::Response { id: rid, result }) if rid == id => {
                    let r = result.map_err(|e| io::Error::other(e.to_string()))?;
                    let pe = r.pointer("/capabilities/positionEncoding").and_then(Value::as_str);
                    c.position_encoding = pe.and_then(PositionEncoding::from_lsp).unwrap_or(PositionEncoding::Utf16);
                    break;
                }
                Ok(LspEvent::Exited) | Err(_) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(_) => {}
            }
        }
        c.notify("initialized", json!({}))?;
        Ok((c, erx))
    }

    pub fn request(&self, method: &str, params: Value) -> io::Result<i64> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        send(&self.tx, &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        Ok(id)
    }

    pub fn notify(&self, method: &str, params: Value) -> io::Result<()> {
        send(&self.tx, &json!({"jsonrpc":"2.0","method":method,"params":params}))
    }

    pub fn did_open(&self, uri: &str, language_id: &str, version: i64, text: &str) -> io::Result<()> {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument":{"uri":uri,"languageId":language_id,"version":version,"text":text}}),
        )
    }

    /// 増分変更。行・列は LSP 側の単位([`Self::position_encoding`])に変換済みで渡す。
    pub fn did_change(&self, uri: &str, version: i64, range: [(u64, usize); 2], text: &str) -> io::Result<()> {
        let [(l0, c0), (l1, c1)] = range;
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri":uri,"version":version},
                "contentChanges": [{
                    "range": {"start":{"line":l0,"character":c0},"end":{"line":l1,"character":c1}},
                    "text": text
                }]
            }),
        )
    }

    pub fn did_close(&self, uri: &str) -> io::Result<()> {
        self.notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}))
    }

    pub fn shutdown(mut self) -> io::Result<()> {
        let _ = self.request("shutdown", Value::Null);
        let _ = self.notify("exit", Value::Null);
        let _ = self.child.wait();
        Ok(())
    }
}

fn send(tx: &Mutex<BufWriter<ChildStdin>>, v: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(v)?;
    write_message(&mut *tx.lock().unwrap(), &body)
}

fn classify(v: Value, tx: &Mutex<BufWriter<ChildStdin>>) -> LspEvent {
    let method = v.get("method").and_then(Value::as_str).map(str::to_owned);
    let id = v.get("id").cloned();
    match (method, id) {
        (Some(method), Some(id)) => {
            let _ = send(tx, &json!({"jsonrpc":"2.0","id":id,"result":null}));
            LspEvent::ServerRequest { method, params: v.get("params").cloned().unwrap_or(Value::Null) }
        }
        (Some(method), None) => LspEvent::Notification { method, params: v.get("params").cloned().unwrap_or(Value::Null) },
        (None, Some(id)) => {
            let id = id.as_i64().unwrap_or(-1);
            let result = match v.get("error") {
                Some(e) => Err(e.clone()),
                None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
            };
            LspEvent::Response { id, result }
        }
        (None, None) => LspEvent::Notification { method: String::new(), params: v },
    }
}

/// 簡易 file:// URI(パーセントエンコードは空白など最低限のみ)。
pub fn path_to_uri(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.replace('%', "%25").replace(' ', "%20").replace('#', "%23").replace('?', "%3F");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

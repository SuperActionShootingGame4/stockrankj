//! 標準入出力のMCPサーバー。公開ファイルと自枠の受付だけを扱い、DBとネットワークは使わない。
use serde_json::{json, Value as V};
use std::{
    env,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
};
use stockrank_ai_contract::{check_review, check_schema, preview, strict_json, tools, Key};
use stockrank_domain::{log, Clock, Error, Result, SystemClock};
use stockrank_exchange::Exchange;

/// JSON-RPCの外枠と末尾改行を含む1メッセージの上限
pub const MAX_LINE: usize = 512 * 1024;
const VERSIONS: [&str; 2] = ["2025-11-25", "2025-06-18"];

pub struct Server {
    exchange: Exchange,
    client: String,
    clock: Box<dyn Clock>,
}
#[derive(PartialEq, Clone, Copy)]
pub enum Phase {
    New,
    Agreed,
    Ready,
}

impl Server {
    pub fn new(dir: PathBuf, client: &str, demo: bool, clock: Box<dyn Clock>) -> Self {
        Self {
            exchange: Exchange::new(dir, demo),
            client: client.into(),
            clock,
        }
    }
    pub fn call(&self, name: &str, args: &V) -> Result<V> {
        check_schema(name, "inputSchema", args)?;
        let lock = self.exchange.lock()?;
        let cx = self.exchange.context(&lock)?;
        let bad = |e: serde_json::Error| Error::input("SCHEMA", e.to_string());
        match name {
            "get_analysis_context" => serde_json::to_value(&cx).map_err(bad),
            "get_review_status" => {
                cx.expect(&serde_json::from_value::<Key>(args.clone()).map_err(bad)?)?;
                serde_json::to_value(self.exchange.status(&cx, &self.client)?).map_err(bad)
            }
            "preview_review" => {
                serde_json::to_value(preview(&cx, &check_review(&cx, args)?)).map_err(bad)
            }
            "submit_review" => {
                let review = check_review(&cx, args)?;
                let current = || {
                    if self.exchange.context(&lock)? == cx {
                        Ok(())
                    } else {
                        Err(Error::input("STALE_CONTEXT", "受付中に依頼が変わりました"))
                    }
                };
                let r = self.exchange.submit(
                    &lock,
                    &cx,
                    &self.client,
                    "mcp",
                    &review,
                    self.clock.as_ref(),
                    current,
                )?;
                serde_json::to_value(r).map_err(bad)
            }
            _ => Err(Error::input("UNKNOWN_TOOL", name)),
        }
    }
    /// 1メッセージを処理する。通知には応答しない。
    pub fn respond(&self, msg: &V, phase: &mut Phase) -> Option<V> {
        let id = msg.get("id").cloned();
        let shown = id
            .clone()
            .filter(|v| v.is_string() || v.is_number())
            .unwrap_or(V::Null);
        let err = |n: i32, t: &str| {
            Some(json!({"jsonrpc":"2.0","id":shown,"error":{"code":n,"message":t}}))
        };
        let method = match msg["method"].as_str() {
            Some(m) if msg["jsonrpc"] == "2.0" => m,
            _ => return err(-32600, "Invalid Request"),
        };
        if id.is_none() {
            if method == "notifications/initialized" && *phase == Phase::Agreed {
                *phase = Phase::Ready;
            }
            return None;
        }
        if shown.is_null() {
            return err(-32600, "Invalid Request");
        }
        let out = match method {
            "initialize" if *phase == Phase::New => {
                let Some(want) = msg["params"]["protocolVersion"].as_str() else {
                    return err(-32602, "protocolVersion is required");
                };
                let ver = VERSIONS
                    .iter()
                    .find(|v| **v == want)
                    .unwrap_or(&VERSIONS[0]);
                *phase = Phase::Agreed;
                json!({"protocolVersion":ver,"capabilities":{"tools":{"listChanged":false}},
                    "serverInfo":{"name":"stockrank","version":env!("CARGO_PKG_VERSION")}})
            }
            "initialize" => return err(-32600, "Already initialized"),
            "ping" => json!({}),
            "tools/list" | "tools/call" if *phase != Phase::Ready => {
                return err(-32600, "Initialize first")
            }
            "tools/list" => json!({"tools": tools()}),
            "tools/call" => {
                let Some(name) = msg["params"]["name"].as_str() else {
                    return err(-32602, "Tool name is required");
                };
                let args = msg["params"]
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let began = std::time::Instant::now();
                let r = self.call(name, &args);
                // 提案の中身は残さず、操作と結果だけを記録する。
                let mut f = json!({"client": self.client, "tool": name, "ms": began.elapsed().as_millis() as u64});
                match &r {
                    Ok(v) => {
                        f["receipt_id"] = v["receipt_id"].clone();
                        f["state"] = v["state"].clone();
                        log::info("tool", f);
                    }
                    Err(e) => {
                        f["code"] = json!(e.code);
                        f["message"] = json!(e.message);
                        log::warn("tool", f);
                    }
                }
                match r {
                    Ok(v) => {
                        json!({"content":[{"type":"text","text":v.to_string()}],"structuredContent":v,"isError":false})
                    }
                    Err(e) if e.code == "UNKNOWN_TOOL" => return err(-32602, "Unknown tool"),
                    Err(e) => {
                        json!({"content":[{"type":"text","text":e.code},{"type":"text","text":e.message}],"isError":true})
                    }
                }
            }
            _ => return err(-32601, "Method not found"),
        };
        Some(json!({"jsonrpc":"2.0","id":shown,"result":out}))
    }
    pub fn serve(&self, mut input: impl BufRead, mut out: impl Write) -> io::Result<()> {
        let mut phase = Phase::New;
        loop {
            let mut line = Vec::new();
            let n = (&mut input)
                .take(MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut line)?;
            if n == 0 {
                return Ok(());
            }
            if n > MAX_LINE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "TOO_LARGE: 1メッセージの上限512KiBを超えたため接続を終了します",
                ));
            }
            let reply = match strict_json(&line) {
                Ok(m) => self.respond(&m, &mut phase),
                Err(_) => Some(
                    json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
                ),
            };
            if let Some(v) = reply {
                let mut s = v.to_string();
                s.push('\n');
                if s.len() > MAX_LINE {
                    return Err(io::Error::other("TOO_LARGE: 応答が512KiBを超えました"));
                }
                out.write_all(s.as_bytes())?;
                out.flush()?;
            }
        }
    }
}

pub fn run() -> io::Result<()> {
    let a: Vec<_> = env::args().collect();
    if a.len() != 5
        || a[1] != "--client"
        || !matches!(a[2].as_str(), "codex" | "claude")
        || !matches!(a[3].as_str(), "--demo-dir" | "--exchange-dir")
        || !Path::new(&a[4]).is_absolute()
    {
        eprintln!("使い方: stockrank-mcp --client codex|claude --demo-dir|--exchange-dir 絶対パス");
        std::process::exit(2);
    }
    let s = Server::new(
        PathBuf::from(&a[4]),
        &a[2],
        a[3] == "--demo-dir",
        Box::new(SystemClock),
    );
    let state = if a[3] == "--demo-dir" {
        Some(Path::new(&a[4]).join("state"))
    } else {
        log::state_dir()
    };
    if let Some(p) = state {
        log::init(&p, "stockrank-mcp");
    }
    log::info("start", json!({"client": a[2], "mode": a[3]}));
    let r = s.serve(io::stdin().lock(), io::stdout().lock());
    if let Err(e) = &r {
        log::error("end", json!({"client": a[2], "message": e.to_string()}));
    }
    r
}

#[cfg(test)]
mod tests;

use super::*;
use std::{fs, sync::Arc};
use stockrank_ai_contract::{Context, DEMO_CONTEXT, MAX_REVIEW};
use stockrank_domain::{time::Stamp, TestClock};

/// 試験用の領域。会社の方針に合わせ、自動削除せず .work/ に残す。
fn dir(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.work/test");
    fs::create_dir_all(&root).unwrap();
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(root)
        .unwrap()
        .keep()
}
struct Shared(Arc<TestClock>);
impl Clock for Shared {
    fn now(&self) -> Stamp {
        self.0.now()
    }
}
fn review() -> V {
    serde_json::from_str(include_str!("../examples/review.json")).unwrap()
}
fn unverified() -> V {
    let mut r = review();
    for row in r["reviews"].as_array_mut().unwrap() {
        row["decision"] = json!("unverified");
        row["target_delta_bp"] = json!(0);
        row["trade_delta_bp"] = json!(0);
        row["sources"] = json!([]);
    }
    r
}
fn demo(d: &Path, client: &str) -> Server {
    Server::new(d.into(), client, true, Box::new(SystemClock))
}
fn live(d: &Path, client: &str, now: &str) -> (Server, Arc<TestClock>) {
    let c = Arc::new(TestClock::new(now));
    let x = Exchange::new(d.into(), false);
    let mut cx: Context = serde_json::from_str(DEMO_CONTEXT).unwrap();
    cx.mode = "live".into();
    x.publish(&x.lock().unwrap(), &cx).unwrap();
    (
        Server::new(d.into(), client, false, Box::new(Shared(c.clone()))),
        c,
    )
}
fn key() -> V {
    json!({"run_id":"sample-20261211","snapshot_id":"r01"})
}

#[test]
fn t19_distinct_receipts_and_no_overwrite() {
    let d = dir("t19");
    let s = demo(&d, "codex");
    let mut r = review();
    assert_eq!(
        s.call("preview_review", &r).unwrap()["rows"][0]["net_bp"],
        90
    );
    assert_eq!(
        s.call("get_review_status", &key()).unwrap()["state"],
        "not_submitted"
    );
    let receipt = s.call("submit_review", &r).unwrap();
    // 行順だけの違いは同じ提案として扱う。
    r["reviews"].as_array_mut().unwrap().reverse();
    assert_eq!(s.call("submit_review", &r).unwrap(), receipt);
    r["market_summary"] = json!("different");
    assert_eq!(s.call("submit_review", &r).unwrap_err().code, "CONFLICT");
    let other = demo(&d, "claude");
    assert_eq!(
        other.call("get_review_status", &key()).unwrap()["state"],
        "not_submitted"
    );
    assert_ne!(other.call("submit_review", &r).unwrap(), receipt);
    assert_eq!(fs::read_dir(d.join("demo-queue")).unwrap().count(), 2);
}
#[test]
fn t19_concurrent_submissions_keep_one_receipt_per_slot() {
    let d = dir("t19c");
    let done: Vec<_> = (0..8)
        .map(|i| {
            let d = d.clone();
            std::thread::spawn(move || {
                demo(&d, ["codex", "claude"][i % 2])
                    .call("submit_review", &review())
                    .unwrap()
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|t| t.join().unwrap()["receipt_id"].to_string())
        .collect();
    assert_eq!(
        done.iter().collect::<std::collections::BTreeSet<_>>().len(),
        2
    );
    assert_eq!(fs::read_dir(d.join("demo-queue")).unwrap().count(), 2);
}
#[test]
fn t23_live_window() {
    for (at, want) in [
        ("2026-12-14T07:59:59.999+09:00", "WINDOW_CLOSED"),
        ("2026-12-14T08:00:00+09:00", "queued"),
        ("2026-12-14T08:59:59.999+09:00", "queued"),
        ("2026-12-14T09:00:00+09:00", "WINDOW_CLOSED"),
    ] {
        let (s, _) = live(&dir("t23"), "codex", at);
        let got = s.call("submit_review", &unverified()).map_or_else(
            |e| e.code.to_string(),
            |v| v["state"].as_str().unwrap().into(),
        );
        assert_eq!(got, want, "{at}");
    }
    // 書込中に締切を過ぎた場合は配置しない。
    let d = dir("t23b");
    let (s, c) = live(&d, "codex", "2026-12-14T08:59:59+09:00");
    c.sequence(&["2026-12-14T08:59:59+09:00", "2026-12-14T09:00:00+09:00"]);
    assert_eq!(
        s.call("submit_review", &unverified()).unwrap_err().code,
        "WINDOW_CLOSED"
    );
    assert_eq!(fs::read_dir(d.join("pending")).unwrap().count(), 0);
}
#[test]
fn live_mode_rejects_demo_links_and_missing_context() {
    let d = dir("live");
    let (s, _) = live(&d, "codex", "2026-12-14T08:30:00+09:00");
    assert_eq!(
        s.call("submit_review", &review()).unwrap_err().code,
        "BAD_URL"
    );
    let x = Exchange::new(d.clone(), false);
    x.withdraw(&x.lock().unwrap()).unwrap();
    for (t, a) in [
        ("get_analysis_context", json!({})),
        ("get_review_status", key()),
    ] {
        assert_eq!(s.call(t, &a).unwrap_err().code, "DATA_UNAVAILABLE");
    }
    assert!(d.join("retired/context.0.json").exists());
    fs::write(d.join("context.json"), DEMO_CONTEXT).unwrap();
    assert_eq!(
        s.call("get_analysis_context", &json!({})).unwrap_err().code,
        "MODE"
    );
    x.withdraw(&x.lock().unwrap()).unwrap();
    std::os::unix::fs::symlink(d.join("retired/context.0.json"), d.join("context.json")).unwrap();
    assert_eq!(
        s.call("get_analysis_context", &json!({})).unwrap_err().code,
        "READ_FAILED"
    );
}
fn talk(s: &Server, lines: &[String]) -> (Vec<V>, io::Result<()>) {
    let mut out = Vec::new();
    let r = s.serve(lines.concat().as_bytes(), &mut out);
    let text = String::from_utf8(out).unwrap();
    (
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect(),
        r,
    )
}
fn line(v: V) -> String {
    format!("{v}\n")
}
fn hello(ver: &str) -> Vec<String> {
    vec![
        line(
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":ver}}),
        ),
        line(json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
    ]
}
#[test]
fn t16_protocol_versions_and_errors() {
    let s = demo(&dir("t16"), "codex");
    for (ask, got) in [
        ("2025-11-25", "2025-11-25"),
        ("2025-06-18", "2025-06-18"),
        ("1999-01-01", "2025-11-25"),
    ] {
        let mut v = hello(ask);
        v.push(line(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})));
        v.push(line(json!({"jsonrpc":"2.0","id":"x","method":"nope"})));
        v.push(line(
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"nope"}}),
        ));
        v.push("{broken\n".into());
        v.push("{\"jsonrpc\":\"2.0\",\"id\":1,\"id\":2,\"method\":\"ping\"}\n".into());
        v.push(line(json!({"jsonrpc":"2.0","method":"ping"})));
        let (r, end) = talk(&s, &v);
        assert!(end.is_ok());
        assert_eq!(r[0]["result"]["protocolVersion"], got);
        assert_eq!(r[1]["result"]["tools"].as_array().unwrap().len(), 4);
        assert_eq!(r[2]["error"]["code"], -32601);
        assert_eq!(r[3]["error"]["code"], -32602);
        assert_eq!(r[4]["error"]["code"], -32700);
        assert_eq!(r[5]["error"]["code"], -32700);
        assert_eq!(r.len(), 6);
    }
    let (r, _) = talk(
        &s,
        &[line(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))],
    );
    assert_eq!(r[0]["error"]["code"], -32600);
}
#[test]
fn t45_line_and_review_limits_are_inclusive() {
    let s = demo(&dir("t45"), "codex");
    let ping = |n: usize| {
        let base = r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#;
        format!("{base}{}\n", " ".repeat(n - base.len() - 1))
    };
    assert_eq!(talk(&s, &[ping(MAX_LINE)]).0.len(), 1);
    let (r, end) = talk(&s, &[ping(MAX_LINE + 1), ping(100)]);
    assert!(r.is_empty() && end.is_err());
    // 30銘柄の依頼で、空白なしの再出力サイズを上限へ合わせる。

    let mut cx: Context = serde_json::from_str(DEMO_CONTEXT).unwrap();
    let c = cx.candidates[0].clone();
    cx.candidates = (0..30)
        .map(|i| {
            let mut c = c.clone();
            c.code = format!("{:04}0", i + 1000);
            c.base_rank = i + 1;
            c
        })
        .collect();
    let source = |n: usize| json!({"title":"\u{1}".repeat(200),"url":format!("https://a.jp/{}", "\"".repeat(n)),"published_at":"2026-12-11T16:00:00+09:00"});
    let build = |last: usize| {
        let rows: Vec<_> = cx
            .candidates
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let n = if i < 27 { 1290 } else { last };
                json!({"code":c.code,"decision":"unchanged","target_delta_bp":0,"trade_delta_bp":0,
                    "reason":"\u{1}".repeat(320),"sources":[source(n),source(n),source(n)]})
            })
            .collect();
        json!({"schema_version":"1.1","run_id":cx.run_id,"snapshot_id":"r01","model_label":"m","market_summary":"x","reviews":rows})
    };
    let size = |v: &V| v.to_string().len();
    let mut v = build(0);
    let mut gap = MAX_REVIEW as i64 - size(&v) as i64;
    assert!(gap > 0, "{gap}");
    // URL中の引用符は2バイト、英字は1バイトになる。
    'fill: for i in 27..30 {
        for j in 0..3 {
            let take = gap.min(1480);
            v["reviews"][i]["sources"][j]["url"] =
                json!(format!("https://a.jp/{}", "b".repeat(take as usize)));
            gap -= take;
            if gap == 0 {
                break 'fill;
            }
        }
    }
    assert_eq!(size(&v), MAX_REVIEW, "残り{gap}");

    assert!(check_review(&cx, &v).is_ok());
    v["market_summary"] = json!("xx");
    assert_eq!(check_review(&cx, &v).unwrap_err().code, "TOO_LARGE");
}

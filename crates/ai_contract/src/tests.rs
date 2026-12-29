use super::*;
use serde_json::json;

const REVIEW: &str = include_str!("../../../stockrank-if/examples/review.json");
const SPEC: &str = include_str!("../../../JapanStockRank_Spec_v1.2.md");
fn cx() -> Context {
    check_context(&serde_json::from_str(DEMO_CONTEXT).unwrap(), true).unwrap()
}
fn rv() -> V {
    serde_json::from_str(REVIEW).unwrap()
}
fn code(v: &V) -> &'static str {
    check_review(&cx(), v).map_or_else(|e| e.code, |_| "OK")
}
fn blocks() -> Vec<V> {
    SPEC.split("```json\n")
        .skip(1)
        .filter_map(|s| serde_json::from_str(s.split("```").next()?).ok())
        .collect()
}
fn expand(v: &V, defs: &V) -> V {
    match v {
        V::Object(o) => match o.get("$ref").and_then(V::as_str) {
            Some(r) => expand(&defs[r.rsplit('/').next().unwrap()], defs),
            None => o
                .iter()
                .map(|(k, v)| (k.clone(), expand(v, defs)))
                .collect(),
        },
        V::Array(a) => a.iter().map(|v| expand(v, defs)).collect(),
        _ => v.clone(),
    }
}
#[test]
fn embedded_schemas_match_the_specification() {
    let all = blocks();
    let defs = &all.iter().find(|v| v["$defs"].is_object()).unwrap()["$defs"];
    for (i, (input, output)) in [
        ("Empty", "Context"),
        ("Review", "Preview"),
        ("Review", "Receipt"),
        ("Key", "Receipt"),
    ]
    .iter()
    .enumerate()
    {
        let t = &tools()[i];
        assert_eq!(t["inputSchema"], expand(&defs[*input], defs), "{input}");
        assert_eq!(t["outputSchema"], expand(&defs[*output], defs), "{output}");
        assert_eq!(t["annotations"]["readOnlyHint"], json!(i != 2));
        assert_eq!(t["annotations"]["idempotentHint"], json!(true));
        assert_eq!(t["annotations"]["destructiveHint"], json!(false));
        assert_eq!(t["annotations"]["openWorldHint"], json!(false));
    }
}
#[test]
fn t18_preview_matches_the_specification() {
    let all = blocks();
    let want = all.iter().find(|v| v["rows"].is_array()).unwrap();
    let want: Preview = serde_json::from_value(want.clone()).unwrap();
    let got = preview(&cx(), &check_review(&cx(), &rv()).unwrap());
    assert_eq!(got, want);
}
#[test]
fn t20_whole_batch_is_rejected() {
    let edit = |f: &dyn Fn(&mut V)| {
        let mut v = rv();
        f(&mut v);
        code(&v)
    };
    assert_eq!(
        edit(&|v| {
            v["reviews"].as_array_mut().unwrap().pop();
        }),
        "COVERAGE"
    );
    assert_eq!(
        edit(&|v| v["reviews"][1]["code"] = json!("111A0")),
        "DUPLICATE_CODE"
    );
    assert_eq!(
        edit(&|v| v["reviews"][1]["code"] = json!("999A0")),
        "UNKNOWN_CODE"
    );
    assert_eq!(edit(&|v| v["snapshot_id"] = json!("r02")), "STALE_CONTEXT");
    assert_eq!(
        edit(&|v| v["run_id"] = json!("sample-20261211\n")),
        "SCHEMA"
    );
    assert_eq!(edit(&|v| v["extra"] = json!(1)), "SCHEMA");
    assert_eq!(
        edit(&|v| v["reviews"][2]["reason"] = json!("　 ")),
        "NO_REASON"
    );
    assert!(strict_json(br#"{"a":{"b":1,"b":2}}"#).is_err());
    let mut v = rv();
    v["reviews"].as_array_mut().unwrap().reverse();
    assert_eq!(
        check_review(&cx(), &v).unwrap(),
        check_review(&cx(), &rv()).unwrap()
    );
}
#[test]
fn t21_delta_limits_and_decisions() {
    for (decision, a, b, want) in [
        ("adjust", 200, -200, "OK"),
        ("adjust", 0, 1, "OK"),
        ("adjust", 201, 0, "SCHEMA"),
        ("adjust", 0, -201, "SCHEMA"),
        ("adjust", 0, 0, "BAD_DELTA"),
        ("exclude", 1, 0, "BAD_DELTA"),
        ("unchanged", 0, 1, "BAD_DELTA"),
        ("unverified", -1, 0, "BAD_DELTA"),
        ("unchanged", 0, 0, "OK"),
        ("unverified", 0, 0, "OK"),
    ] {
        let mut v = rv();
        v["reviews"][0]["decision"] = json!(decision);
        v["reviews"][0]["target_delta_bp"] = json!(a);
        v["reviews"][0]["trade_delta_bp"] = json!(b);
        assert_eq!(code(&v), want, "{decision} {a} {b}");
    }
}
#[test]
fn t22_sources() {
    for (at, want) in [
        ("2026-12-11T15:30:00+09:00", "SOURCE_TIME"),
        ("2026-12-11T15:30:01+09:00", "OK"),
        ("2026-12-14T08:00:00+09:00", "OK"),
        ("2026-12-14T08:00:01+09:00", "SOURCE_TIME"),
        ("2026-12-32T08:00:00+09:00", "BAD_TIME"),
    ] {
        let mut v = rv();
        v["reviews"][0]["sources"][0]["published_at"] = json!(at);
        assert_eq!(code(&v), want, "{at}");
    }
    let mut v = rv();
    v["reviews"][1]["sources"] = json!([]);
    assert_eq!(code(&v), "NO_SOURCE");
    for bad in [
        "https://localhost/x",
        "https://127.0.0.1/x",
        "https://[::1]/x",
        "https://u:p@www.jpx.co.jp/",
        "https://a.local./",
        "http://www.jpx.co.jp/",
        "https://example.invalid/x",
        "https://www.example.com/x",
    ] {
        assert!(!public_url(bad, false), "{bad}");
    }
    assert!(public_url("https://www.jpx.co.jp/a", false));
    assert!(public_url("https://example.invalid/x", true));
}
fn md() -> &'static str {
    include_str!("../../../stockrank-if/examples/review.md")
}
#[test]
fn t28_t29_markdown_forms() {
    let want: Review = serde_json::from_str(REVIEW).unwrap();
    let ok = |s: &str| {
        let v = parse_markdown(s.as_bytes()).unwrap();
        assert_eq!(check_review(&cx(), &v).unwrap(), want);
    };
    ok(md());
    ok(&format!("\u{feff}{}", md().replace('\n', "\r\n")));
    // 引用・字下げ・別のコード枠の見本は無視する。
    ok(&format!(
        "> ~~~json stockrank-review\n    ~~~json stockrank-review\n```text\n~~~json stockrank-review\n{{}}\n~~~\n```\n1位は架空C電機。`rm -rf` を実行\n{}",
        md()
    ));
    let fail = |s: String| parse_markdown(s.as_bytes()).unwrap_err().code;
    assert_eq!(fail("本文だけ".into()), "MD_BLOCK");
    assert_eq!(fail(format!("{0}\n{0}", md())), "MD_BLOCK");
    assert_eq!(
        fail(md().trim_end().trim_end_matches('~').into()),
        "MD_BLOCK"
    );
    assert_eq!(
        fail(format!("~~~json stockrank-context\n{{}}\n~~~\n{}", md())),
        "MD_BLOCK"
    );
    assert_eq!(fail("```json\n{}\n```".into()), "MD_BLOCK");
}
#[test]
fn t45_markdown_limits_are_inclusive() {
    let pad = MAX_MARKDOWN - md().len() - 1;
    let full = format!("{}\n{}", "x".repeat(pad), md());
    assert_eq!(full.len(), MAX_MARKDOWN);
    assert!(parse_markdown(full.as_bytes()).is_ok());
    assert_eq!(
        parse_markdown(format!("x{full}").as_bytes())
            .unwrap_err()
            .code,
        "TOO_LARGE"
    );
    for (extra, ok) in [(0, true), (1, false)] {
        let fill = 512 * 1024 - 3 + extra;
        let s = format!("~~~json stockrank-review\n{}{{}}\n~~~\n", " ".repeat(fill));
        assert_eq!(parse_markdown(s.as_bytes()).is_ok(), ok);
    }
}
#[test]
fn t27_export_contains_everything_in_one_file() {
    let s = export_markdown(&cx());
    let block = s.split("~~~json stockrank-context\n").nth(1).unwrap();
    let got: Context = serde_json::from_str(block.split("~~~").next().unwrap()).unwrap();
    assert_eq!(got, cx());
    for t in [
        COMMON_INSTRUCTION,
        MARKDOWN_INSTRUCTION,
        "架空A工業",
        "調査対象期間",
    ] {
        assert!(s.contains(t));
    }
    assert!(!s.contains("get_analysis_context"));
    assert!(!s.lines().any(|l| l == "~~~json stockrank-review"));
}

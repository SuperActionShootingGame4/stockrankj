//! AI連携の型、入力制限、根拠の検査、補正と試算。SQLやGUIに依存しない。
mod markdown;
mod strict;
mod types;

pub use markdown::{export_markdown, parse_markdown, MAX_MARKDOWN};
pub use strict::strict_json;
pub use types::*;

use serde_json::Value as V;
use std::{collections::BTreeSet, sync::OnceLock};
use stockrank_domain::{
    rank::adjust_yen,
    time::{parse_stamp, Stamp},
    Error, Result,
};
use url::Url;

pub const SCHEMA_VERSION: &str = "1.1";
pub const INSTRUCTION_VERSION: &str = "1.2-1";
pub const COMMON_INSTRUCTION: &str = include_str!("common.md");
pub const MCP_INSTRUCTION: &str = include_str!("mcp.md");
pub const MARKDOWN_INSTRUCTION: &str = include_str!("markdown.md");
pub const TOOLS: &str = include_str!("../../../stockrank-if/spec/tools.json");
pub const REVIEW_SCHEMA: &str = include_str!("../../../stockrank-if/spec/review.schema.json");
pub const DEMO_CONTEXT: &str = include_str!("../../../stockrank-if/examples/context.json");
/// Reviewを空白なしで再出力したときの上限
pub const MAX_REVIEW: usize = 384 * 1024;

pub fn tools() -> &'static V {
    static T: OnceLock<V> = OnceLock::new();
    T.get_or_init(|| serde_json::from_str(TOOLS).expect("tools.json"))
}
fn err(code: &'static str, message: impl Into<String>) -> Error {
    Error::input(code, message)
}
/// tools.json の各スキーマで検査する。
pub fn check_schema(tool: &str, side: &str, data: &V) -> Result<()> {
    let t = tools()
        .as_array()
        .and_then(|a| a.iter().find(|t| t["name"] == tool))
        .ok_or_else(|| err("UNKNOWN_TOOL", tool))?;
    let v = jsonschema::validator_for(&t[side]).map_err(|e| err("SCHEMA", e.to_string()))?;
    let first = v.iter_errors(data).next();
    match first {
        Some(e) => Err(err(
            "SCHEMA",
            format!("{} の形式が仕様に合いません", e.instance_path),
        )),
        None => Ok(()),
    }
}

pub fn check_context(v: &V, demo: bool) -> Result<Context> {
    check_schema("get_analysis_context", "outputSchema", v)?;
    let cx: Context =
        serde_json::from_value(v.clone()).map_err(|e| err("BAD_CONTEXT", e.to_string()))?;
    if (cx.mode == "demo") != demo {
        return Err(err("MODE", "実運用とデモの依頼が混在しています"));
    }
    let t = |s: &str| parse_stamp(s).map_err(|e| err("BAD_CONTEXT", e.message));
    let (from, cutoff) = (t(&cx.news_from)?, t(&cx.news_cutoff)?);
    let (entry, target) = (t(&cx.entry_at)?, t(&cx.target_at)?);
    if !(from < cutoff && cutoff < entry && entry < target)
        || cutoff.date_naive() != entry.date_naive()
    {
        return Err(err("BAD_CONTEXT", "依頼の時刻の前後関係が不正です"));
    }
    let mut codes = BTreeSet::new();
    for (i, c) in cx.candidates.iter().enumerate() {
        if !codes.insert(&c.code) || c.base_rank != i as i64 + 1 {
            return Err(err(
                "BAD_CONTEXT",
                format!("{} の順位またはコードが不正です", c.code),
            ));
        }
        if ((c.base_target_yen * 100.).round() / 100. - c.base_target_yen).abs() > 1e-9 {
            return Err(err(
                "BAD_CONTEXT",
                format!("{} の予測終値は小数2桁以内です", c.code),
            ));
        }
    }
    Ok(cx)
}
impl Context {
    /// 新規の受付と確定を認める時間帯。デモは実時計の制限を受けない。
    pub fn open_at(&self, now: Stamp) -> Result<bool> {
        Ok(self.mode == "demo"
            || (now >= parse_stamp(&self.news_cutoff)? && now < parse_stamp(&self.entry_at)?))
    }
    pub fn key(&self) -> Key {
        Key {
            run_id: self.run_id.clone(),
            snapshot_id: self.snapshot_id.clone(),
        }
    }
    pub fn expect(&self, key: &Key) -> Result<()> {
        if *key == self.key() {
            Ok(())
        } else {
            Err(err(
                "STALE_CONTEXT",
                "現行の依頼と版が異なります。依頼を読み直してください",
            ))
        }
    }
    pub fn receipt_id(&self, client: &str) -> String {
        format!("{}.{}.{client}", self.run_id, self.snapshot_id)
    }
    pub fn receipt(&self, client: &str, queued: bool) -> Receipt {
        Receipt {
            run_id: self.run_id.clone(),
            snapshot_id: self.snapshot_id.clone(),
            mode: self.mode.clone(),
            client: client.into(),
            state: if queued { "queued" } else { "not_submitted" }.into(),
            receipt_id: self.receipt_id(client),
        }
    }
}

/// 構造・対象・判断・根拠・数値を検査し、一次順位順に並べたReviewを返す。
pub fn check_review(cx: &Context, v: &V) -> Result<Review> {
    check_schema("submit_review", "inputSchema", v)?;
    let mut r: Review =
        serde_json::from_value(v.clone()).map_err(|e| err("SCHEMA", e.to_string()))?;
    let size = serde_json::to_vec(&r).map_or(usize::MAX, |b| b.len());
    if size > MAX_REVIEW {
        return Err(err(
            "TOO_LARGE",
            format!("Reviewは{MAX_REVIEW}バイトまでです（{size}）"),
        ));
    }
    cx.expect(&Key {
        run_id: r.run_id.clone(),
        snapshot_id: r.snapshot_id.clone(),
    })?;
    if r.reviews.len() != cx.candidates.len() {
        return Err(err(
            "COVERAGE",
            format!(
                "対象は{}件ですが{}件です",
                cx.candidates.len(),
                r.reviews.len()
            ),
        ));
    }
    let mut seen = BTreeSet::new();
    for row in &r.reviews {
        if !seen.insert(&row.code) {
            return Err(err("DUPLICATE_CODE", row.code.clone()));
        }
        let c = cx
            .candidates
            .iter()
            .find(|c| c.code == row.code)
            .ok_or_else(|| err("UNKNOWN_CODE", row.code.clone()))?;
        check_row(cx, c, row)?;
    }
    r.reviews
        .sort_by_key(|row| cx.candidates.iter().position(|c| c.code == row.code));
    Ok(r)
}
fn check_row(cx: &Context, c: &Candidate, row: &ReviewRow) -> Result<()> {
    let fail =
        |code, field: &str, why: &str| Err(err(code, format!("{} {field}: {why}", row.code)));
    let changed = row.target_delta_bp != 0 || row.trade_delta_bp != 0;
    if (row.decision == Decision::Adjust) != changed {
        return fail("BAD_DELTA", "decision", "補正値と判断が矛盾しています");
    }
    if matches!(row.decision, Decision::Adjust | Decision::Exclude) && row.sources.is_empty() {
        return fail("NO_SOURCE", "sources", "補正・見送りには出典が必要です");
    }
    if row.reason.trim().is_empty() {
        return fail("NO_REASON", "reason", "理由が空です");
    }
    let (from, to) = (parse_stamp(&cx.news_from)?, parse_stamp(&cx.news_cutoff)?);
    for s in &row.sources {
        let Ok(at) = parse_stamp(&s.published_at) else {
            return fail("BAD_TIME", "published_at", "存在しない日時です");
        };
        if at <= from || at > to {
            return fail("SOURCE_TIME", "published_at", "対象期間外の公表です");
        }
        if s.title.trim().is_empty() {
            return fail("NO_SOURCE", "title", "出典のタイトルが空です");
        }
        if !public_url(&s.url, cx.mode == "demo") {
            return fail("BAD_URL", "url", "外部のHTTPS URLを指定してください");
        }
    }
    if adjust_yen(c.base_target_yen, row.target_delta_bp) <= 0.
        || c.base_trade_bp + row.trade_delta_bp < -10000
    {
        return fail("BAD_RETURN", "delta", "補正後の予測が成立しません");
    }
    Ok(())
}
/// 構文だけの検査。内容の真偽は利用者が原典で確認する。
pub fn public_url(s: &str, demo: bool) -> bool {
    let Ok(u) = Url::parse(s) else { return false };
    let Some(host) = u.domain() else { return false };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let end = host.rsplit('.').next().unwrap_or("");
    u.scheme() == "https"
        && u.username().is_empty()
        && u.password().is_none()
        && host.contains('.')
        && !matches!(
            end,
            "local" | "localhost" | "internal" | "lan" | "home" | "arpa" | "onion"
        )
        && (demo || !matches!(end, "invalid" | "test" | "example"))
        && (demo
            || !["example.com", "example.net", "example.org"]
                .iter()
                .any(|d| host == *d || host.ends_with(&format!(".{d}"))))
}

/// 公開値だけを使う共通の試算。
pub fn preview(cx: &Context, r: &Review) -> Preview {
    let rows = r
        .reviews
        .iter()
        .filter_map(|row| {
            let c = cx.candidates.iter().find(|c| c.code == row.code)?;
            let net = c.base_trade_bp + row.trade_delta_bp - cx.fee_bp;
            let risk = cx.risk_weight * c.sigma_bp as f64 * 5f64.sqrt();
            Some(PreviewRow {
                code: row.code.clone(),
                decision: row.decision,
                target_yen: adjust_yen(c.base_target_yen, row.target_delta_bp),
                net_bp: net,
                eligible: row.decision != Decision::Exclude && net > 0 && net as f64 - risk > 0.,
            })
        })
        .collect();
    Preview {
        run_id: cx.run_id.clone(),
        snapshot_id: cx.snapshot_id.clone(),
        mode: cx.mode.clone(),
        rows,
    }
}

#[cfg(test)]
mod tests;

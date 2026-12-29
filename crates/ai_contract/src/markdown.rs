use crate::{strict_json, Context, COMMON_INSTRUCTION, MARKDOWN_INSTRUCTION, REVIEW_SCHEMA};
use serde_json::Value as V;
use stockrank_domain::{Error, Result};

pub const MAX_MARKDOWN: usize = 1024 * 1024;
const MAX_BLOCK: usize = 512 * 1024;

fn fence(line: &str) -> Option<(char, usize, &str)> {
    let s = line.trim_start_matches(' ');
    if line.len() - s.len() > 3 {
        return None;
    }
    let ch = s.chars().next().filter(|c| matches!(c, '~' | '`'))?;
    let n = s.chars().take_while(|c| *c == ch).count();
    let info = &s[n..];
    (n >= 3 && !(ch == '`' && info.contains('`'))).then_some((ch, n, info))
}
/// トップレベルの専用フェンスだけを読む。本文や他のコード枠からは値を推測しない。
pub fn parse_markdown(raw: &[u8]) -> Result<V> {
    let bad = |s: &str| Error::input("MD_BLOCK", s);
    if raw.len() > MAX_MARKDOWN {
        return Err(Error::input("TOO_LARGE", "Markdownは1MiBまでです"));
    }
    let text = std::str::from_utf8(raw)
        .map_err(|_| Error::input("INVALID_JSON", "UTF-8ではありません"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut open: Option<(char, usize, bool)> = None;
    let mut body = String::new();
    let mut found = None;
    for line in text.split_inclusive('\n') {
        let l = line.trim_end_matches(['\n', '\r']);
        if let Some((ch, n, review)) = open {
            let end =
                fence(l).is_some_and(|(c, m, info)| c == ch && m >= n && info.trim().is_empty());
            if end && (!review || l.starts_with('~')) {
                open = None;
                if review {
                    found = Some(std::mem::take(&mut body));
                }
            } else if review {
                body += line;
                if body.len() > MAX_BLOCK {
                    return Err(Error::input("TOO_LARGE", "専用ブロックは512KiBまでです"));
                }
            }
            continue;
        }
        let Some((ch, n, _)) = fence(l) else { continue };
        let special = l.starts_with("~~~json stockrank-");
        let review = l.trim_end() == "~~~json stockrank-review";
        if special && !review {
            return Err(bad("回答以外の専用ブロックが含まれています"));
        }
        if review && found.is_some() {
            return Err(bad("回答用の専用ブロックが複数あります"));
        }
        open = Some((ch, n, review));
    }
    if open.is_some() {
        return Err(bad("コードブロックが閉じられていません"));
    }
    let body = found.ok_or_else(|| bad("回答用の専用ブロックがありません"))?;
    strict_json(body.as_bytes()).map_err(|e| Error::input("INVALID_JSON", e.to_string()))
}

fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\n', '\r'], " ")
}
pub fn export_markdown(cx: &Context) -> String {
    let day = &cx.news_from[..10];
    let demo = if cx.mode == "demo" {
        "\n**デモ: 架空データです。実際の調査や投資判断には使用しないでください。**\n"
    } else {
        ""
    };
    let mut s = format!(
        "# AI分析依頼 {day} 基準\n{demo}\n\
         - 依頼ID: run_id `{}`、snapshot_id `{}`\n\
         - 調査対象期間: {} より後、{} まで（日本時間）\n\
         - 買付想定: {}\n- 評価予定: {}\n\
         - 費用: {}bp、リスク係数: {}（どちらもツール側で計算）\n\n\
         予測終値は、基準日から5営業日後の終値の見込み（円、基準日の株数基準）です。\
         売買期間の予測は、翌営業日の始値で買い5営業日目の終値で売る場合の費用前騰落率です。\
         2つは別々に推定した値で、1bpは0.01%です。\n\n## 分析の指示\n\n{COMMON_INSTRUCTION}\n{MARKDOWN_INSTRUCTION}\n\
         ## 対象銘柄\n\n| 順位 | コード | 銘柄 | 業種 | 一次予測終値（円） | 費用前予測（bp） | 日次変動率（bp） |\n|---:|---|---|---|---:|---:|---:|\n",
        cx.run_id, cx.snapshot_id, cx.news_from, cx.news_cutoff, cx.entry_at, cx.target_at, cx.fee_bp, cx.risk_weight
    );
    for c in &cx.candidates {
        s += &format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            c.base_rank,
            c.code,
            cell(&c.name),
            cell(&c.sector),
            c.base_target_yen,
            c.base_trade_bp,
            c.sigma_bp
        );
    }
    s += &format!(
        "\n## 分析依頼データ\n\n~~~json stockrank-context\n{}\n~~~\n",
        serde_json::to_string_pretty(cx).expect("context")
    );
    s += &format!(
        "\n## 返却するReviewの仕様\n\n\
         返却用ブロックの開始行は波線3つに続けて `json stockrank-review`、終了行は波線3つです。\n\n\
         | 項目 | 型と条件 |\n|---|---|\n\
         | schema_version | 文字列 \"1.1\" |\n\
         | run_id、snapshot_id | 依頼と同じ文字列 |\n\
         | model_label | 1〜80文字。不明なら unknown |\n\
         | market_summary | 1〜600文字。検索できなかった場合はその事実も記載 |\n\
         | reviews | 対象{}件を各1回 |\n\
         | reviews[].code | 依頼と同じ5文字 |\n\
         | reviews[].decision | adjust、unchanged、exclude、unverified のいずれか |\n\
         | reviews[].target_delta_bp、trade_delta_bp | 整数 -200〜200。adjustは少なくとも一方が0以外、ほかは両方0 |\n\
         | reviews[].reason | 1〜320文字。空白だけは不可 |\n\
         | reviews[].sources | 0〜3件。adjustとexcludeは1件以上 |\n\
         | sources[].title、url | 1〜200文字、1〜1500文字のHTTPS URL |\n\
         | sources[].published_at | 例 2026-12-11T16:00:00+09:00。調査対象期間内 |\n\n\
         上記以外の項目は追加できません。次はJSON Schemaです。\n\n~~~json\n{}\n~~~\n",
        cx.candidates.len(),
        REVIEW_SCHEMA.trim()
    );
    s
}

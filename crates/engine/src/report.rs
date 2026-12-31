use crate::{
    ai::{Proposal, CLIENTS},
    daily::Run,
    outcome::{mean, metrics, summarize, Outcome, Outcomes, State},
    selection::{apply, conflicts},
    App,
};
use chrono::NaiveDate;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value as V};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use stockrank_ai_contract::{Context as Request, Decision, COMMON_INSTRUCTION, MCP_INSTRUCTION};
use stockrank_domain::{rank::rank, Bar, Context, Error, Prediction, Result, FEATURE_NAMES};
use stockrank_exchange::write_file;
use stockrank_store::sql;

/// 締切時に固定した、または現在の最終順位
struct Final {
    label: String,
    kind: &'static str,
    selection: Option<i64>,
    decided_at: Option<String>,
    snapshot: Option<String>,
    rows: Vec<Prediction>,
}
#[derive(Clone, Debug, Default)]
pub struct EvalFilter {
    pub from: Option<String>,
    pub to: Option<String>,
    pub model: Option<String>,
    pub sector: Option<String>,
    pub paper_only: bool,
    pub top: usize,
}
impl App {
    fn query(&self, text: &str, p: impl rusqlite::Params) -> Result<Vec<V>> {
        let mut q = self.store.db.prepare(text).map_err(sql)?;
        let names: Vec<String> = q.column_names().into_iter().map(String::from).collect();
        let rows = q
            .query_map(p, |r| {
                let mut o = serde_json::Map::new();
                for (i, n) in names.iter().enumerate() {
                    use rusqlite::types::ValueRef as R;
                    let v = match r.get_ref(i)? {
                        R::Integer(v) => json!(v),
                        R::Real(v) => json!(v),
                        R::Text(v) => json!(String::from_utf8_lossy(v)),
                        _ => V::Null,
                    };
                    o.insert(n.clone(), v);
                }
                Ok(V::Object(o))
            })
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }
    /// 最新の正常版、最終試行、データ日、候補件数、警告。
    pub fn status(&self) -> Result<V> {
        let run = self.active()?;
        let last = self.query("SELECT id,kind,day,started_at,ended_at,status,code,message FROM jobs WHERE kind='daily' ORDER BY id DESC LIMIT 1", [])?;
        let data = self.query(
            "SELECT max(day) AS day FROM import_days WHERE kind='bars' AND source=?",
            [&self.settings.source],
        )?;
        let mut warnings = Vec::new();
        if last.first().is_some_and(|j| {
            matches!(
                j["status"].as_str(),
                Some("failed" | "interrupted" | "cancelled")
            )
        }) {
            warnings.push(json!("更新未完了: 前回の正常版を表示しています"));
        }
        // 暦が足りないときは対象日を推測しない。
        let target = (!self.demo && self.settings.source != "jquants-free")
            .then(|| self.store.calendar(&self.settings.source))
            .transpose()?
            .and_then(|c| c.target_day(self.now(), self.settings.minute).ok());
        if let Some(t) = target.filter(|t| run.as_ref().is_none_or(|r| r.day < *t)) {
            warnings.push(json!(format!("未実行: {t}分の更新がまだです")));
        }
        let late = run.as_ref().is_some_and(|r| self.entry_passed(r));
        if late {
            warnings.push(json!("寄り付き経過・参考"));
        }
        let publish = self.query(
            "SELECT detail FROM audit_events WHERE event='publish_failed' ORDER BY id DESC LIMIT 1",
            [],
        )?;
        let n = run
            .as_ref()
            .map(|r| self.candidates(&r.run_id))
            .transpose()?;
        Ok(json!({
            "events": self.event_status()?, "mode": self.mode(), "run_id": run.as_ref().map(|r| &r.run_id), "day": run.as_ref().map(|r| r.day),
            "decided_at": run.as_ref().map(|r| &r.decided_at), "candidates": n, "last_attempt": last.first(),
            "data_day": data.first().map(|d| &d["day"]), "after_open": late, "warnings": warnings,
            "last_publish_failure": publish.first().map(|p| &p["detail"]),
        }))
    }
    fn candidates(&self, run: &str) -> Result<i64> {
        self.store
            .db
            .query_row("SELECT candidates FROM runs WHERE run_id=?", [run], |r| {
                r.get(0)
            })
            .map_err(sql)
    }
    fn final_rows(&self, run: &Run) -> Result<Final> {
        let fixed: Option<(String, Option<i64>)> = self
            .store
            .db
            .query_row(
                "SELECT state,selection_id FROM evaluation_sets WHERE day=? AND (run_id=? OR run_id IS NULL)",
                params![run.day.to_string(), run.run_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        if let Some((state, _)) = fixed.as_ref().filter(|f| f.0 != "fixed") {
            let label = if state == "held" {
                "評価保留（復元により履歴を確認できません）"
            } else {
                "実運用版なし"
            };
            return Ok(Final {
                label: label.into(),
                kind: "none",
                selection: None,
                decided_at: None,
                snapshot: None,
                rows: vec![],
            });
        }
        let pick = match fixed {
            Some((_, None)) => None,
            Some((_, Some(id))) => self
                .store
                .db
                .query_row(
                    "SELECT id,kind,snapshot_id,decided_at FROM selection_versions WHERE id=?",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(sql)?,
            None => self.latest_selection(run.seq)?,
        };
        self.selection_view(run, pick)
    }
    fn selection_view(
        &self,
        run: &Run,
        pick: Option<(i64, String, Option<String>, String)>,
    ) -> Result<Final> {
        if let Some((id, _, snapshot, at)) = pick.clone().filter(|p| p.1 == "ai") {
            let rows = self.selection_rows(id)?;
            return Ok(Final {
                label: format!("AI見直し版（対象{}件）", rows.len()),
                kind: "ai",
                selection: Some(id),
                decided_at: Some(at),
                snapshot,
                rows,
            });
        }
        Ok(Final {
            label: "一次版全体".into(),
            kind: "base",
            selection: pick.as_ref().map(|p| p.0),
            decided_at: pick.map(|p| p.3),
            snapshot: None,
            rows: self.predictions(&run.run_id)?,
        })
    }
    /// 直前営業日の同じ種類の順位。版がなければ None。
    fn previous(&self, run: &Run, last: bool) -> Result<Option<BTreeMap<String, u32>>> {
        let cal = self.store.calendar(&run.source)?;
        let day = cal.business().into_iter().rfind(|d| *d < run.day);
        let Some(id) = day.map(|d| self.active_on(d)).transpose()?.flatten() else {
            return Ok(None);
        };
        let rows = if last {
            let f = self.final_rows(&self.run(&id)?)?;
            if f.kind == "none" {
                return Ok(None);
            }
            f.rows
        } else {
            self.predictions(&id)?
        };
        Ok(Some(
            rows.into_iter()
                .filter_map(|r| Some((r.code, r.rank?)))
                .collect(),
        ))
    }
    fn state_text(&self, run: &Run) -> &'static str {
        if self.demo {
            "デモ"
        } else if run.mode == "late" {
            "締切後の計算・検証用"
        } else if self.entry_passed(run) {
            "寄り付き経過・参考"
        } else {
            "次回の候補"
        }
    }
    /// 画面用の順位。kind は base か final。過去の採用版は selection で指定する。
    pub fn view(&self, run_id: Option<&str>, kind: &str, selection: Option<i64>) -> Result<V> {
        let settings = json!(self.settings);
        let run = match run_id {
            Some(id) => Some(self.run(id)?),
            None => self.active()?,
        };
        let head = self.status()?;
        let Some(run) = run else {
            return Ok(
                json!({"mode": self.mode(), "status": head, "settings": settings, "rows": [], "label": "まだ順位がありません"}),
            );
        };
        let fin = if let Some(id) = selection {
            let s = self
                .store
                .db
                .query_row(
                    "SELECT id,kind,snapshot_id,decided_at FROM selection_versions WHERE id=? AND run_id=?",
                    params![id, run.run_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(sql)?
                .ok_or_else(|| Error::input("UNKNOWN_SELECTION", "採用版がありません"))?;
            self.selection_view(&run, Some(s))?
        } else {
            self.final_rows(&run)?
        };
        let last = kind == "final" || selection.is_some();
        let base = self.predictions(&run.run_id)?;
        let base_rank: BTreeMap<_, _> = base.iter().map(|r| (r.code.clone(), r.rank)).collect();
        let rows = if last { &fin.rows } else { &base };
        let prev = self.previous(&run, last)?;
        let (version, out) = self.outcomes(&run.run_id)?;
        let stars: BTreeSet<String> = self
            .query("SELECT code FROM favorites", [])?
            .iter()
            .filter_map(|v| Some(v["code"].as_str()?.to_string()))
            .collect();
        let unverified = self.unverified(&run, &fin)?;
        let shown: Vec<_> = rows
            .iter()
            .map(|r| {
                let o = out.get(&r.code).copied().unwrap_or(Outcome::waiting(State::Waiting));
                let was = match &prev {
                    None => json!("比較なし"),
                    Some(p) => p.get(&r.code).map_or(json!("新規"), |v| json!(v)),
                };
                json!({"code": r.code, "name": r.name, "market": r.market, "sector": r.sector, "close": r.close,
                    "target": r.target, "trade": r.trade, "sigma": r.sigma, "net": r.net, "score": r.score, "rank": r.rank,
                    "review": r.review, "reason": r.reason, "source": r.source, "median": r.median, "previous": was, "cost": r.close * 100.,
                    "base_rank": base_rank.get(&r.code), "favorite": stars.contains(&r.code), "outcome": o})
            })
            .collect();
        let (excl, quality): (String, String) = self
            .store
            .db
            .query_row(
                "SELECT exclusions,quality FROM runs WHERE run_id=?",
                [&run.run_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(sql)?;
        let excl: BTreeMap<String, String> = serde_json::from_str(&excl).or_store("除外理由")?;
        let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
        for r in excl
            .values()
            .chain(base.iter().map(|r| &r.reason).filter(|r| !r.is_empty()))
        {
            *reasons.entry(r.clone()).or_default() += 1;
        }
        let universe: Vec<_> = base.iter().map(|r| r.code.clone()).collect();
        Ok(json!({
            "mode": self.mode(), "status": head, "settings": settings, "run_id": run.run_id, "seq": run.seq, "day": run.day,
            "buy_day": run.window.buy_day, "eval_day": run.window.eval_day, "window": run.window, "decided_at": run.decided_at,
            "state": self.state_text(&run), "kind": if last { "final" } else { "base" },
            "label": if last { fin.label.clone() } else { "一次順位".into() }, "final_label": fin.label, "final_kind": fin.kind,
            "selection_id": fin.selection, "selection_at": fin.decided_at, "selection_snapshot": fin.snapshot,
            "count": rows.iter().filter(|r| r.rank.is_some()).count(), "unverified": unverified, "conditions": run.settings,
            "exclusions": reasons, "quality": serde_json::from_str::<V>(&quality).unwrap_or(V::Null),
            "outcome_version": version, "metrics": metrics(rows, &out, &universe, self.settings.top as usize), "rows": shown,
        }))
    }
    fn unverified(&self, run: &Run, f: &Final) -> Result<usize> {
        let Some(snap) = &f.snapshot else {
            return Ok(0);
        };
        let ps = self.proposals(&self.request(&run.run_id, snap)?.cx)?;
        Ok(f.rows
            .iter()
            .filter(|r| {
                ps.get(&r.source)
                    .and_then(|p| p.review.reviews.iter().find(|v| v.code == r.code))
                    .is_none_or(|v| v.decision == Decision::Unverified)
            })
            .count())
    }
    /// 直近60日のローソク足、予測の内訳、過去の予測と実績。
    pub fn detail(&self, run_id: &str, code: &str) -> Result<V> {
        let run = self.run(run_id)?;
        let row = self
            .predictions(run_id)?
            .into_iter()
            .find(|r| r.code == code)
            .ok_or_else(|| Error::input("UNKNOWN_CODE", format!("{code}の予測はありません")))?;
        let mut bars: Vec<(String, Bar)> = Vec::new();
        let mut q = self
            .store
            .db
            .prepare(
                "SELECT b.day,b.o,b.h,b.l,b.c,b.vo,b.va,b.factor FROM runs r JOIN snapshot_parts p ON p.snapshot_id=r.snapshot_id AND p.kind='bars'
                 JOIN bars b ON b.import_id=p.import_id AND b.day=p.day AND b.code=?2 WHERE r.run_id=?1 ORDER BY b.day DESC LIMIT 60",
            )
            .map_err(sql)?;
        let found = q
            .query_map([run_id, code], |r| {
                let v: Vec<String> = (1..8).map(|i| r.get(i)).collect::<rusqlite::Result<_>>()?;
                Ok((r.get(0)?, Bar::parse(&v)))
            })
            .map_err(sql)?;
        for r in found {
            bars.push(r.map_err(sql)?);
        }
        let mut f = 1.;
        let mut candles = Vec::new();
        for (d, b) in &bars {
            if b.valid() {
                candles.push(json!({"day": d, "o": b.o * f, "h": b.h * f, "l": b.l * f, "c": b.c * f, "va": b.va}));
            } else {
                candles.push(json!({"day": d, "o": null}));
            }
            f *= b.factor;
        }
        candles.reverse();
        let explain = row.contributions.zip(row.intercepts).map(|(c, i)| {
            let one = |k: usize| {
                let mut v: Vec<_> = (0..if run.settings.financials {
                    FEATURE_NAMES.len()
                } else {
                    stockrank_domain::PRICE_FEATURES
                })
                    .map(|j| json!({"name": FEATURE_NAMES[j], "value": c[k][j]}))
                    .collect();
                v.sort_by(|a, b| {
                    b["value"]
                        .as_f64()
                        .map(f64::abs)
                        .unwrap_or(0.)
                        .total_cmp(&a["value"].as_f64().map(f64::abs).unwrap_or(0.))
                });
                json!({"intercept": i[k], "terms": v, "total": i[k] + c[k].iter().sum::<f64>()})
            };
            json!({"A": one(0), "B": one(1)})
        });
        let mut past = Vec::new();
        for v in self.query(
            "SELECT r.run_id,r.day FROM active_runs a JOIN runs r ON r.run_id=a.run_id WHERE a.mode=? AND r.day<=? ORDER BY r.day DESC LIMIT 20",
            params![self.mode(), run.day.to_string()],
        )? {
            let id = v["run_id"].as_str().unwrap_or_default();
            let body: Option<String> = self
                .store
                .db
                .query_row("SELECT body FROM predictions WHERE run_id=? AND code=?", [id, code], |r| r.get(0))
                .optional()
                .map_err(sql)?;
            if let Some(b) = body {
                let p: Prediction = serde_json::from_str(&b).or_store("予測")?;
                let o = self.outcomes(id)?.1.get(code).copied().unwrap_or(Outcome::waiting(State::Waiting));
                past.push(json!({"day": v["day"], "rank": p.rank, "target": p.target, "net": p.net, "outcome": o}));
            }
        }
        Ok(
            json!({"run_id": run_id, "row": row, "candles": candles, "explain": explain, "history": past,
            "demo": self.demo, "note": if self.demo { "デモデータなし" } else { "" }}),
        )
    }
    /// 実運用の版の一覧と、締切時に固定した版の成績。過去検証は別に返す。
    pub fn history(&self, from: Option<&str>, to: Option<&str>, k: usize) -> Result<V> {
        let (a, b) = (from.unwrap_or("0000"), to.unwrap_or("9999"));
        let runs = self.query(
            "SELECT r.run_id,r.mode,r.day,r.buy_day,r.eval_day,r.decided_at,r.candidates,r.source,
               EXISTS(SELECT 1 FROM active_runs a WHERE a.run_id=r.run_id) AS active,
               e.state AS fixed_state,e.run_id AS fixed_run,e.selection_id AS fixed_selection
             FROM runs r LEFT JOIN evaluation_sets e ON e.day=r.day WHERE r.day BETWEEN ? AND ? ORDER BY r.day DESC,r.decided_at DESC LIMIT 500",
            [a, b],
        )?;
        let selections = self.query(
            "SELECT id,run_id,snapshot_id,parent,kind,decided_at,targets,remaining FROM selection_versions ORDER BY id DESC LIMIT 500",
            [],
        )?;
        let mut days = Vec::new();
        for (run, _, _, order, _) in self.fixed(from, to)? {
            let all = self.predictions(&run.run_id)?;
            let (version, out) = self.outcomes(&run.run_id)?;
            let universe: Vec<_> = all.iter().map(|r| r.code.clone()).collect();
            let rows = self.final_rows(&run)?.rows;
            debug_assert_eq!(
                rows.iter().filter(|r| r.rank.is_some()).count(),
                order.len()
            );
            let mut m = metrics(&rows, &out, &universe, k);
            m["day"] = json!(run.day);
            m["version"] = json!(version);
            days.push(m);
        }
        let backtests = self.query(
            "SELECT id,at,params,json_extract(body,'$.summary') AS summary,json_extract(body,'$.exploratory') AS exploratory,
              json_extract(body,'$.later_version_days') AS later FROM backtests ORDER BY id DESC LIMIT 50",
            [],
        )?;
        let pending = self.query(
            "SELECT id,created_at,evaluation_from,evaluation_to,
            json_extract(params,'$.opt.top') AS top,json_extract(params,'$.cfg.source') AS source
            FROM backtest_plans WHERE result_id IS NULL ORDER BY id DESC",
            [],
        )?;
        let missing = self.query("SELECT day,state FROM evaluation_sets WHERE state<>'fixed' AND day BETWEEN ? AND ? ORDER BY day DESC", [a, b])?;
        Ok(
            json!({"runs": runs, "selections": selections, "live": {"top": k, "days": days, "summary": summarize(&days)},
            "missing": missing, "plans":pending, "backtests": backtests, "backtest_range": self.backtest_range()?}),
        )
    }
    pub fn backtest_result(&self, id: i64) -> Result<V> {
        let s: Option<String> = self
            .store
            .db
            .query_row("SELECT body FROM backtests WHERE id=?", [id], |r| r.get(0))
            .optional()
            .map_err(sql)?;
        let mut v: V = serde_json::from_str(
            &s.ok_or_else(|| Error::input("UNKNOWN", "検証結果がありません"))?,
        )
        .or_store("検証結果")?;
        v["id"] = json!(id);
        Ok(v)
    }
    /// 保存済みの検証結果をJSONファイルに書き出す。
    pub fn export_backtest(&self, id: i64, output: &Path, overwrite: bool) -> Result<V> {
        let v = self.backtest_result(id)?;
        if output.symlink_metadata().is_ok() && !overwrite {
            return Err(Error::input(
                "EXISTS",
                "既存のファイルがあります。上書きする場合は --overwrite を指定してください",
            ));
        }
        write_file(output, format!("{v}\n").as_bytes(), overwrite)?;
        Ok(json!({"output": output, "id": id, "days": v["days"].as_array().map_or(0, Vec::len)}))
    }
    #[allow(clippy::type_complexity)]
    fn fixed(
        &self,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<Vec<(Run, Option<i64>, Option<String>, Vec<String>, Vec<String>)>> {
        let mut out = Vec::new();
        if self.demo {
            // デモは締切を持たないため、現在の選択をそのまま評価対象とする。
            if let Some(run) = self.active()? {
                let f = self.final_rows(&run)?;
                let cx = self.latest_request(&run)?.map(|r| r.cx);
                let ids = match &cx {
                    Some(c) => self
                        .proposals(c)?
                        .into_values()
                        .filter(|p| p.state == "ok")
                        .map(|p| p.receipt_id)
                        .collect(),
                    None => vec![],
                };
                let order = f
                    .rows
                    .iter()
                    .filter(|r| r.rank.is_some())
                    .map(|r| r.code.clone())
                    .collect();
                out.push((run, f.selection, cx.map(|c| c.snapshot_id), order, ids));
            }
            return Ok(out);
        }
        for v in self.query(
            "SELECT * FROM evaluation_sets WHERE state='fixed' AND day BETWEEN ? AND ? ORDER BY day",
            [from.unwrap_or("0000"), to.unwrap_or("9999")],
        )? {
            let list = |k: &str| serde_json::from_str(v[k].as_str().unwrap_or("[]")).unwrap_or_default();
            out.push((
                self.run(v["run_id"].as_str().unwrap_or_default())?,
                v["selection_id"].as_i64(),
                v["compare_snapshot"].as_str().map(String::from),
                list("ordering"),
                list("receipts"),
            ));
        }
        Ok(out)
    }

    // ---- AI ----
    /// 依頼・公開・受付・両枠の提案と、選択の初期値。
    pub fn compare(&self, run_id: Option<&str>) -> Result<V> {
        let run = match run_id {
            Some(id) => self.run(id)?,
            None => self
                .active()?
                .ok_or_else(|| Error::input("DATA_UNAVAILABLE", "有効な一次予測がありません"))?,
        };
        let req = self.latest_request(&run)?;
        let latest = self.latest_selection(run.seq)?;
        let mut choices = BTreeMap::new();
        let mut verified = BTreeSet::new();
        let mut proposals = json!({});
        let mut rows = Vec::new();
        let mut warnings = Vec::new();
        if let Some(r) = &req {
            choices =
                r.cx.candidates
                    .iter()
                    .map(|c| (c.code.clone(), "base".to_string()))
                    .collect();
            // 確定済みの同じ依頼を開いた場合だけ選択を復元する。
            if let Some((id, _, _, _)) = latest
                .as_ref()
                .filter(|s| s.1 == "ai" && s.2.as_ref() == Some(&r.cx.snapshot_id))
            {
                for v in self.query(
                    "SELECT code,source,verified FROM selection_rows WHERE selection_id=?",
                    [id],
                )? {
                    let code = v["code"].as_str().unwrap_or_default().to_string();
                    if v["verified"] == 1 {
                        verified.insert(code.clone());
                    }
                    choices.insert(code, v["source"].as_str().unwrap_or("base").into());
                }
            }
            let ps = self.proposals(&r.cx)?;
            warnings = conflicts(&r.cx, &ps);
            for (c, p) in &ps {
                proposals[c] = json!({"receipt_id": p.receipt_id, "channel": p.channel, "model": p.model, "service": p.service,
                    "received_at": p.received_at, "checked_at": p.checked_at, "state": p.state, "note": p.note,
                    "market_summary": p.review.market_summary});
            }
            for c in &r.cx.candidates {
                let mut v = json!(c);
                for (slot, p) in &ps {
                    let row = p.review.reviews.iter().find(|x| x.code == c.code);
                    let view = p.preview["rows"]
                        .as_array()
                        .and_then(|a| a.iter().find(|x| x["code"] == c.code.as_str()));
                    v[slot] = json!({"review": row, "preview": view});
                }
                rows.push(v);
            }
        }
        let waiting = self.exchange.receipts()?;
        let slots: BTreeMap<_, _> = CLIENTS
            .iter()
            .map(|c| {
                let state = match (proposals.get(c), &req) {
                    (Some(p), _) if p["state"] == "ok" => "承認待ち",
                    (Some(p), _) if p["state"] == "late" => "参考専用（締切後に回収）",
                    (Some(_), _) => "無効",
                    (None, Some(r)) if waiting.contains(&r.cx.receipt_id(c)) => "受付済み",
                    _ => "未提出",
                };
                (*c, state)
            })
            .collect();
        let past_requests = self.query(
            "SELECT snapshot_id,state,publish,created_at,ended_at FROM analysis_requests WHERE run_id=? ORDER BY rowid",
            [&run.run_id],
        )?;
        Ok(json!({
            "run_id": run.run_id, "seq": run.seq, "day": run.day, "window": run.window, "after_open": self.entry_passed(&run),
            "request": req.as_ref().map(|r| json!({"snapshot_id": r.cx.snapshot_id, "state": r.state, "created_at": r.created_at, "context": r.cx})),
            "requests": past_requests, "slots": slots, "proposals": proposals, "rows": rows, "choices": choices, "verified": verified,
            "warnings": warnings, "parent": latest.as_ref().map_or(0, |s| s.0),
            "confirmed": latest.map(|s| json!({"id": s.0, "kind": s.1, "snapshot_id": s.2, "decided_at": s.3})),
            "mcp_enabled": self.settings.mcp, "directory": self.exchange.dir, "demo": self.demo,
            "instruction": format!("{COMMON_INSTRUCTION}\n{MCP_INSTRUCTION}"), "export_name": self.export_name()?,
        }))
    }
    /// 同じ依頼を使い、一次・各AI・確定の成績を比べる。
    pub fn ai_evaluation(&self, f: &EvalFilter) -> Result<V> {
        let mut series: BTreeMap<&str, Vec<V>> = BTreeMap::new();
        let mut pairs: BTreeMap<&str, Vec<V>> = BTreeMap::new();
        let mut counts: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
        let mut excluded = Vec::new();
        let mut absent: BTreeMap<&str, usize> = BTreeMap::new();
        let mut no_request = 0;
        let mut adopted_days = 0;
        let mut receipts_used = Vec::new();
        for (run, selection, snap, _, receipts) in self.fixed(f.from.as_deref(), f.to.as_deref())? {
            let Some(snap) = snap else {
                no_request += 1;
                continue;
            };
            let cx = self.request(&run.run_id, &snap)?.cx;
            let ps: BTreeMap<_, _> = self
                .proposals(&cx)?
                .into_iter()
                .filter(|(_, p)| receipts.contains(&p.receipt_id))
                .filter(|(_, p)| f.model.as_ref().is_none_or(|m| *m == p.model))
                .collect();
            let out = self.outcomes(&run.run_id)?.1;
            let base: Vec<_> = self
                .predictions(&run.run_id)?
                .into_iter()
                .filter(|r| cx.candidates.iter().any(|c| c.code == r.code))
                .collect();
            let pick = selection
                .map(|id| self.selection_rows(id))
                .transpose()?
                .filter(|r| !r.is_empty());
            if pick.is_some() {
                adopted_days += 1;
                if f.paper_only { continue; }
            }
            let k = f.top.max(1).min(cx.candidates.len());
            let mut versions = vec![
                ("base", base.clone()),
                ("final", pick.unwrap_or_else(|| base.clone())),
            ];
            for c in CLIENTS {
                match ps.get(c) {
                    Some(p) => {
                        versions.push((c, adopt(&base, p, &run)));
                        receipts_used.push(json!({
                            "day":run.day,"slot":c,"run_id":run.run_id,"snapshot_id":snap,
                            "receipt_id":p.receipt_id,"model":p.model,"checked_at":p.checked_at,
                            "entry_at":run.window.entry_at,"selection_id":selection,
                        }));
                        self.count_rows(
                            c,
                            f.sector.as_deref(),
                            p,
                            &base,
                            &out,
                            &run,
                            &mut counts,
                            &mut excluded,
                            &mut pairs,
                        );
                    }
                    None => *absent.entry(c).or_default() += 1,
                }
            }
            for (name, rows) in versions {
                let top: Vec<_> = rows
                    .into_iter()
                    .filter(|r| r.rank.is_some())
                    .take(k)
                    .filter(|r| f.sector.as_ref().is_none_or(|s| *s == r.sector))
                    .collect();
                let mut m = metrics(&top, &out, &[], k);
                m["day"] = json!(run.day);
                m["requested"] = json!(cx.candidates.len());
                m["compared"] = json!(k);
                series.entry(name).or_default().push(m);
            }
        }
        let summary = |v: &[V]| summarize(v);
        let base = series.get("base").cloned().unwrap_or_default();
        let mut table = json!({});
        for (name, days) in &series {
            let mut s = summary(days);
            // 差は、双方が評価できる同じ日だけを対にして求める。
            let diff: Vec<_> = base
                .iter()
                .map(|b| {
                    let d = days.iter().find(|d| b["day"] == d["day"])?;
                    Some(d["mean"].as_f64()? - b["mean"].as_f64()?)
                })
                .collect();
            let comparable:Vec<_> = diff.iter().flatten().copied().collect();
            s["vs_base"] = json!(mean(comparable.iter().copied()));
            s["vs_base_days"] = json!(comparable.len());
            s["vs_base_better"] = json!(comparable.iter().filter(|v| **v > 0.).count());
            s["vs_base_worse"] = json!(comparable.iter().filter(|v| **v < 0.).count());
            s["vs_base_ci95"] = json!(crate::validation::interval(&diff));
            if let Some(c) = counts.get(name) {
                let total = c["total"].max(1) as f64;
                let n = |k: &str| c.get(k).copied().unwrap_or(0) as f64;
                s["researched_rate"] = json!(1. - n("unverified") / total);
                s["adjust_rate"] = json!(n("adjust") / total);
                s["exclude_rate"] = json!(n("exclude") / total);
                s["requested"] = json!(c["total"]);
            }
            if let Some(n) = absent.get(name) {
                s["absent_days"] = json!(n);
            }
            table[*name] = s;
        }
        let effects: BTreeMap<_, _> = pairs
            .iter()
            .map(|(c, v)| {
                let avg = |k: &str| mean(v.iter().filter_map(|x| x[k].as_f64()));
                let improvements:Vec<_>=v.iter().filter_map(|x|x["error_reduction"].as_f64()).collect();
                (c, json!({"count": v.len(),
                    "price_evaluated":v.iter().filter(|x|x["base_error"].is_number()).count(),
                    "trade_evaluated":improvements.len(),"pending_or_missing":v.len()-improvements.len(),
                    "trade_better":improvements.iter().filter(|v|**v>0.).count(),
                    "trade_worse":improvements.iter().filter(|v|**v<0.).count(),
                    "base_trade_mae":avg("base_trade_error"),"adjusted_trade_mae":avg("adjusted_trade_error"),
                    "trade_error_reduction":avg("error_reduction"),
                    "base_error": avg("base_error"), "adjusted_error": avg("adjusted_error"),
                    "base_direction": avg("base_direction"), "adjusted_direction": avg("adjusted_direction")}))
            })
            .collect();
        let models = self.query("SELECT DISTINCT model FROM ai_reviews ORDER BY model", [])?;
        Ok(
            json!({"top": f.top, "table": table, "days": series, "excluded": excluded, "adjust_effect": effects,
            "absent_days": absent, "days_without_request": no_request, "models": models,
            "mode":self.mode(), "paper_only":f.paper_only, "adopted_days":adopted_days,
            "matched_receipts":receipts_used, "adjust_pairs":pairs}),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn count_rows(
        &self,
        slot: &'static str,
        sector: Option<&str>,
        p: &Proposal,
        base: &[Prediction],
        out: &Outcomes,
        run: &Run,
        counts: &mut BTreeMap<&str, BTreeMap<&str, usize>>,
        excluded: &mut Vec<V>,
        pairs: &mut BTreeMap<&str, Vec<V>>,
    ) {
        for v in &p.review.reviews {
            let Some(b) = base.iter().find(|r| r.code == v.code && sector.is_none_or(|s|s == r.sector)) else {
                continue;
            };
            let c = counts.entry(slot).or_default();
            *c.entry("total").or_default() += 1;
            *c.entry(v.decision.name()).or_default() += 1;
            let o = out
                .get(&v.code)
                .copied()
                .unwrap_or(Outcome::waiting(State::Waiting));
            if v.decision == Decision::Exclude {
                excluded.push(json!({"day": run.day, "slot": slot, "code": v.code, "name": b.name, "outcome": o}));
            }
            if v.decision != Decision::Adjust {
                continue;
            }
            let mut a = b.clone();
            apply(&mut a, v);
            let error = |t: f64| o.price.map(|r| 100. * (t - r).abs() / r);
            let hit = |t: f64| {
                o.trade
                    .map(|r| f64::from(u8::from((t > 0.) == (r + run.settings.fee() > 0.))))
            };
            let trade_error = |pred:f64| o.trade.map(|net| (pred-run.settings.fee()-net).abs());
            let base_error=trade_error(b.trade);
            let adjusted_error=trade_error(a.trade);
            pairs.entry(slot).or_default().push(json!({"day": run.day, "code": v.code, "base_error": error(b.target),
                "receipt_id":p.receipt_id,"trade_state":o.trade_state,"model":p.model,
                "base_trade_error":base_error,"adjusted_trade_error":adjusted_error,
                "error_reduction":base_error.zip(adjusted_error).map(|(b,a)|b-a),
                "adjusted_error": error(a.target), "base_direction": hit(b.trade), "adjusted_direction": hit(a.trade)}));
        }
    }
    pub fn quality_report(&self, from: &str, to: &str) -> Result<V> {
        let d = |s: &str| s.parse::<NaiveDate>().or_input("日付");
        let (a, b) = (d(from)?, d(to)?);
        let source = &self.settings.source;
        let days: Vec<_> = self
            .store
            .calendar(source)?
            .business()
            .into_iter()
            .filter(|d| *d >= a && *d <= b)
            .collect();
        Ok(json!(
            self.load_latest(source, &self.settings, &days)?
                .market
                .quality
        ))
    }
}
/// 1つの提案を全行採用したと仮定した順位。
fn adopt(base: &[Prediction], p: &Proposal, run: &Run) -> Vec<Prediction> {
    let mut rows = base.to_vec();
    for r in &mut rows {
        if let Some(v) = p.review.reviews.iter().find(|v| v.code == r.code) {
            apply(r, v);
        }
    }
    rank(&mut rows, &run.settings);
    rows
}

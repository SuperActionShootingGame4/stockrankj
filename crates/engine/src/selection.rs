use crate::{ai::Proposal, daily::Run, App};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value as V};
use std::collections::{BTreeMap, BTreeSet};
use stockrank_ai_contract::{Context as Request, Decision, ReviewRow};
use stockrank_domain::{
    rank::{rank, to_bp, yen2, EXCLUDED},
    sha256,
    time::precise,
    Context, Error, Prediction, Result,
};
use stockrank_store::sql;

/// 銘柄ごとの採用元。すべて base なら一次版全体への復元として扱う。
#[derive(Deserialize, serde::Serialize, Clone, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Choice {
    pub op_id: String,
    pub run_id: String,
    pub snapshot_id: Option<String>,
    pub seq: i64,
    pub parent: i64,
    pub choices: BTreeMap<String, String>,
    /// 原典を確認した銘柄
    pub verified: BTreeSet<String>,
    pub rounding_ack: bool,
    pub digest: String,
}
/// 1提案の1行を元の精度の一次値へ適用する。
pub(crate) fn apply(r: &mut Prediction, v: &ReviewRow) {
    r.target *= 1. + v.target_delta_bp as f64 / 10000.;
    r.trade += v.trade_delta_bp as f64 / 10000.;
    if v.decision == Decision::Exclude {
        r.reason = EXCLUDED.into();
    }
}
struct Trial {
    rows: Vec<Prediction>,
    ai: bool,
    rounding: Vec<V>,
    warnings: Vec<V>,
    view: V,
    digest: String,
    receipts: BTreeMap<String, String>,
}
fn find<'a>(p: &'a Proposal, code: &str) -> Option<&'a ReviewRow> {
    p.review.reviews.iter().find(|r| r.code == code)
}
/// 両枠の提案の食い違いと、双方未確認の行。
pub(crate) fn conflicts(cx: &Request, ps: &BTreeMap<String, Proposal>) -> Vec<V> {
    let (Some(a), Some(b)) = (ps.get("codex"), ps.get("claude")) else {
        return vec![];
    };
    let mut out = Vec::new();
    for c in &cx.candidates {
        let (Some(x), Some(y)) = (find(a, &c.code), find(b, &c.code)) else {
            continue;
        };
        let mut add = |s: &str| out.push(json!({"code": c.code, "warning": s}));
        if x.target_delta_bp * y.target_delta_bp < 0 {
            add("予測終値の補正方向が逆です");
        }
        if x.trade_delta_bp * y.trade_delta_bp < 0 {
            add("売買期間の補正方向が逆です");
        }
        if (x.decision == Decision::Exclude) != (y.decision == Decision::Exclude) {
            add("片方だけが見送りを提案しています");
        }
        if x.decision == Decision::Unverified && y.decision == Decision::Unverified {
            add("両方とも未確認です");
        }
    }
    out
}
impl App {
    fn trial(&self, run: &Run, c: &Choice) -> Result<Trial> {
        let base = self.predictions(&run.run_id)?;
        let ai = c.choices.values().any(|v| v != "base");
        if !ai {
            let n = base.iter().filter(|r| r.rank.is_some()).count();
            let key =
                json!({"run": run.run_id, "seq": run.seq, "base": true, "snapshot": c.snapshot_id});
            return Ok(Trial {
                view: json!({"kind": "base", "label": "一次版全体", "targets": n, "remaining": n,
                    "rows": base.iter().filter(|r| r.rank.is_some()).take(30).collect::<Vec<_>>()}),
                rows: vec![],
                ai,
                rounding: vec![],
                warnings: vec![],
                digest: sha256(key.to_string().as_bytes()),
                receipts: BTreeMap::new(),
            });
        }
        let snap = c.snapshot_id.as_deref().unwrap_or_default();
        let req = self.request(&run.run_id, snap)?;
        if req.seq != run.seq {
            return Err(Error::input("STALE_CONTEXT", "一次版の切替前の依頼です"));
        }
        let proposals = self.proposals(&req.cx)?;
        let codes: BTreeSet<_> = req.cx.candidates.iter().map(|x| x.code.as_str()).collect();
        if codes != c.choices.keys().map(String::as_str).collect() {
            return Err(Error::input(
                "COVERAGE",
                "依頼対象のすべての銘柄について採用元を1つ選んでください",
            ));
        }
        let mut rows: Vec<_> = base
            .into_iter()
            .filter(|r| codes.contains(r.code.as_str()))
            .collect();
        // 公開値だけで計算した場合の採否と順位。元の精度の結果と比べて丸めの影響を示す。
        let mut open = rows.clone();
        for r in &mut open {
            r.target = yen2(r.target);
            r.trade = to_bp(r.trade) as f64 / 10000.;
            r.sigma = to_bp(r.sigma) as f64 / 10000.;
        }
        let mut receipts = BTreeMap::new();
        for r in rows.iter_mut().chain(open.iter_mut()) {
            let slot = c.choices[&r.code].as_str();
            r.source = slot.into();
            if slot == "base" {
                continue;
            }
            let p = proposals
                .get(slot)
                .ok_or_else(|| Error::input("NOT_SUBMITTED", format!("{slot}枠は未提出です")))?;
            if !matches!(p.state.as_str(), "ok" | "late") {
                return Err(Error::input(
                    "BAD_RECEIPT",
                    format!("{slot}枠の提案は使用できません: {}", p.note),
                ));
            }
            let v = find(p, &r.code).ok_or_else(|| Error::input("COVERAGE", r.code.clone()))?;
            apply(r, v);
            receipts.insert(r.code.clone(), p.receipt_id.clone());
        }
        let before: BTreeMap<_, _> = rows.iter().map(|r| (r.code.clone(), r.rank)).collect();
        rank(&mut rows, &run.settings);
        rank(&mut open, &run.settings);
        let public: BTreeMap<_, _> = open.iter().map(|r| (&r.code, r.rank)).collect();
        let rounding: Vec<_> = rows
            .iter()
            .filter(|r| public[&r.code] != r.rank)
            .map(|r| json!({"code": r.code, "rank": r.rank, "public_rank": public[&r.code]}))
            .collect();
        let remaining = rows.iter().filter(|r| r.rank.is_some()).count();
        let shown: Vec<_> = rows
            .iter()
            .map(|r| {
                let mut v = json!(r);
                v["base_rank"] = json!(before[&r.code]);
                v
            })
            .collect();
        let key = json!({"run": run.run_id, "seq": run.seq, "snapshot": snap, "choices": c.choices, "receipts": receipts, "rows": shown});
        Ok(Trial {
            view: json!({"kind": "ai", "label": format!("AI見直し版（対象{}件）", rows.len()),
                "targets": rows.len(), "remaining": remaining, "rows": shown}),
            warnings: conflicts(&req.cx, &proposals),
            rows,
            ai,
            rounding,
            digest: sha256(key.to_string().as_bytes()),
            receipts,
        })
    }
    fn expect_current(&self, c: &Choice) -> Result<Run> {
        let run = self
            .active()?
            .ok_or_else(|| Error::input("DATA_UNAVAILABLE", "有効な一次予測がありません"))?;
        if run.run_id != c.run_id || run.seq != c.seq {
            return Err(Error::input(
                "STALE_CONTEXT",
                "一次版が更新されました。最新の版で比較し直してください",
            ));
        }
        Ok(run)
    }
    /// 保存せずに順位の変化を返す。締切後も参考計算として使える。
    pub fn try_selection(&self, c: &Choice) -> Result<V> {
        let run = self.expect_current(c)?;
        let t = self.trial(&run, c)?;
        let mut v = t.view;
        v["digest"] = json!(t.digest);
        v["rounding"] = json!(t.rounding);
        v["warnings"] = json!(t.warnings);
        v["parent"] = json!(self.latest_selection(run.seq)?.map_or(0, |s| s.0));
        v["open"] = json!(self.selection_open(&run)?);
        Ok(v)
    }
    /// 8時から取引開始の直前まで。開始が8時以前の日は確定できない。
    fn selection_open(&self, run: &Run) -> Result<bool> {
        let now = self.now();
        Ok(self.demo
            || now >= run.window.news_cutoff && run.window.entry_at.is_some_and(|e| now < e))
    }
    #[allow(clippy::type_complexity)]
    pub(crate) fn latest_selection(
        &self,
        seq: i64,
    ) -> Result<Option<(i64, String, Option<String>, String)>> {
        self.store
            .db
            .query_row(
                "SELECT id,kind,snapshot_id,decided_at FROM selection_versions WHERE seq=? ORDER BY id DESC LIMIT 1",
                [seq],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(sql)
    }
    pub(crate) fn selection_rows(&self, id: i64) -> Result<Vec<Prediction>> {
        let mut q = self
            .store
            .db
            .prepare_cached("SELECT body FROM selection_rows WHERE selection_id=? ORDER BY seq")
            .map_err(sql)?;
        let rows = q.query_map([id], |r| r.get::<_, String>(0)).map_err(sql)?;
        rows.map(|r| serde_json::from_str(&r.map_err(sql)?).or_store("採用版"))
            .collect()
    }
    /// 利用者の確定。DB原本から計算し直し、締切を保存の直前に判定する。
    pub fn confirm(&self, c: &Choice) -> Result<V> {
        if c.op_id.is_empty() || c.op_id.len() > 80 {
            return Err(Error::input("OP_ID", "操作IDが必要です"));
        }
        let mut same = c.clone();
        same.digest = String::new();
        let payload = sha256(serde_json::to_string(&same).or_store("選択")?.as_bytes());
        let lock = self.exchange.lock()?;
        self.collect_locked(&lock)?;
        let operated = self.now();
        let tx = self.write()?;
        let old: Option<(i64, String, i64)> = tx
            .query_row(
                "SELECT id,digest,remaining FROM selection_versions WHERE op_id=?",
                [&c.op_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(sql)?;
        if let Some((id, digest, remaining)) = old {
            if digest != payload {
                return Err(Error::input(
                    "CONFLICT",
                    "同じ操作IDで異なる内容が送られました",
                ));
            }
            return Ok(json!({"selection_id": id, "remaining": remaining, "status": "unchanged"}));
        }
        let run = self.expect_current(c)?;
        let current = self.latest_selection(run.seq)?.map_or(0, |s| s.0);
        if current != c.parent {
            return Err(Error::input(
                "STALE_PARENT",
                "別の画面で採用版が更新されました。比較し直してください",
            ));
        }
        let t = self.trial(&run, c)?;
        if t.digest != c.digest {
            return Err(Error::input(
                "RETRY_PREVIEW",
                "試算後に内容が変わりました。再計算してください",
            ));
        }
        let mut base = BTreeMap::new();
        if t.ai {
            let req = self.request(&run.run_id, c.snapshot_id.as_deref().unwrap_or_default())?;
            if req.state != "active" {
                return Err(Error::input(
                    "STALE_CONTEXT",
                    "取消・再発行された依頼は新しく確定できません",
                ));
            }
            let proposals = self.proposals(&req.cx)?;
            for (code, slot) in c.choices.iter().filter(|(_, s)| *s != "base") {
                let p = &proposals[slot];
                if p.state != "ok" {
                    return Err(Error::input("WINDOW_CLOSED", p.note.clone()));
                }
                let needs = find(p, code)
                    .is_some_and(|r| matches!(r.decision, Decision::Adjust | Decision::Exclude));
                if needs && !c.verified.contains(code) {
                    return Err(Error::input(
                        "UNVERIFIED_SOURCE",
                        format!("{code}の出典を原典で確認してください"),
                    ));
                }
            }
            if !t.rounding.is_empty() && !c.rounding_ack {
                return Err(Error::input(
                    "ROUNDING",
                    "丸めの影響で採否または順位が公開値の試算と異なります。差を確認してください",
                ));
            }
            base = self
                .predictions(&run.run_id)?
                .into_iter()
                .map(|r| (r.code.clone(), r))
                .collect();
        }
        let now = self.now();
        let open = self.demo
            || now >= run.window.news_cutoff && run.window.entry_at.is_some_and(|e| now < e);
        if !open {
            return Err(Error::input(
                "WINDOW_CLOSED",
                "確定できるのは8時から取引開始の前までです",
            ));
        }
        let targets = t.view["targets"].as_i64();
        let remaining = t.view["remaining"].as_i64();
        tx.execute(
            "INSERT INTO selection_versions(op_id,digest,seq,run_id,snapshot_id,parent,kind,operated_at,decided_at,targets,remaining)
             VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            params![
                c.op_id,
                payload,
                run.seq,
                run.run_id,
                c.snapshot_id,
                c.parent,
                if t.ai { "ai" } else { "base" },
                precise(operated),
                precise(now),
                targets,
                remaining
            ],
        )
        .map_err(sql)?;
        let id = tx.last_insert_rowid();
        for (i, r) in t.rows.iter().enumerate() {
            let b = &base[&r.code];
            tx.execute(
                "INSERT INTO selection_rows VALUES(?,?,?,?,?,?,?,?,?)",
                params![
                    id,
                    r.code,
                    i as i64,
                    r.source,
                    t.receipts.get(&r.code),
                    b.target,
                    b.trade,
                    c.verified.contains(&r.code),
                    serde_json::to_string(r).or_store("採用版")?
                ],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        Ok(json!({"selection_id": id, "remaining": remaining, "status": "ok"}))
    }
}

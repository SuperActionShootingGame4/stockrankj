use crate::{
    daily::{before, Run},
    primary::context,
    App,
};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value as V};
use std::{collections::BTreeMap, fs, io::Read, path::Path};
use stockrank_ai_contract::{
    check_review, export_markdown, parse_markdown, preview, Context as Request, Packet, Review,
    COMMON_INSTRUCTION, DEMO_CONTEXT, INSTRUCTION_VERSION, MARKDOWN_INSTRUCTION, MAX_MARKDOWN,
    MCP_INSTRUCTION,
};
use stockrank_domain::{
    sha256,
    time::{hm, precise, Stamp},
    Context, Error, Result,
};
use stockrank_exchange::{write_file, Lock};
use stockrank_store::sql;

pub const CLIENTS: [&str; 2] = ["codex", "claude"];

#[derive(Clone, Debug)]
pub struct Issued {
    pub cx: Request,
    pub state: String,
    pub seq: i64,
    pub created_at: String,
    pub ended_at: Option<String>,
}
/// 本体が検査した提案。state は ok（使用可）、late（参考専用）、stale、quarantined。
#[derive(Clone, Debug)]
pub struct Proposal {
    pub receipt_id: String,
    pub channel: String,
    pub model: String,
    pub service: String,
    pub received_at: String,
    pub checked_at: String,
    pub state: String,
    pub note: String,
    pub review: Review,
    pub preview: V,
}
impl App {
    fn requests(&self, run: &str) -> Result<Vec<Issued>> {
        let mut q = self
            .store
            .db
            .prepare_cached("SELECT context,state,seq,created_at,ended_at FROM analysis_requests WHERE run_id=? ORDER BY rowid")
            .map_err(sql)?;
        let rows = q
            .query_map([run], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                ))
            })
            .map_err(sql)?;
        rows.map(|r| {
            let (cx, state, seq, created_at, ended_at) = r.map_err(sql)?;
            Ok(Issued {
                cx: serde_json::from_str(&cx).or_store("分析依頼")?,
                state,
                seq,
                created_at,
                ended_at,
            })
        })
        .collect()
    }
    pub(crate) fn request(&self, run: &str, snap: &str) -> Result<Issued> {
        self.requests(run)?
            .into_iter()
            .find(|r| r.cx.snapshot_id == snap)
            .ok_or_else(|| {
                Error::input("STALE_CONTEXT", format!("分析依頼{run} {snap}はありません"))
            })
    }
    /// 直近の有効化以降に発行した最後の依頼（取消済みも含む）。
    pub(crate) fn latest_request(&self, run: &Run) -> Result<Option<Issued>> {
        Ok(self
            .requests(&run.run_id)?
            .into_iter()
            .rfind(|r| r.seq == run.seq))
    }
    fn current(&self) -> Result<(Run, Option<Issued>)> {
        let run = self
            .active()?
            .ok_or_else(|| Error::input("DATA_UNAVAILABLE", "有効な一次予測がありません"))?;
        let req = self.latest_request(&run)?;
        Ok((run, req))
    }
    fn usable(&self) -> Result<(Run, Issued)> {
        let (run, req) = self.current()?;
        match req {
            Some(r) if r.state == "active" => Ok((run, r)),
            Some(_) => Err(Error::input(
                "STALE_CONTEXT",
                "分析依頼は取り消されています。再発行してください",
            )),
            None => Err(Error::input(
                "DATA_UNAVAILABLE",
                "分析依頼がまだ発行されていません",
            )),
        }
    }
    /// 新しい依頼版を記録する。呼び出し側が書込トランザクションを持つ。
    pub(crate) fn issue(&self, run: &Run, now: Stamp) -> Result<Request> {
        let n = self.requests(&run.run_id)?.len() + 1;
        let snap = format!("r{n:02}");
        let cx = if self.demo {
            serde_json::from_str(DEMO_CONTEXT).or_input("デモ")?
        } else {
            let rows = self.predictions(&run.run_id)?;
            context(
                &run.run_id,
                &snap,
                "live",
                &run.window,
                &run.settings,
                &rows,
            )?
        };
        self.store
            .db
            .execute(
                "INSERT INTO analysis_requests VALUES(?,?,?,?,?,?,'active',?,?,NULL)",
                params![
                    run.run_id,
                    cx.snapshot_id,
                    run.seq,
                    serde_json::to_string(&cx).or_store("分析依頼")?,
                    INSTRUCTION_VERSION,
                    format!(
                        "{COMMON_INSTRUCTION}\n---\n{MCP_INSTRUCTION}\n---\n{MARKDOWN_INSTRUCTION}"
                    ),
                    if self.settings.mcp && !self.demo {
                        "planned"
                    } else {
                        "none"
                    },
                    precise(now)
                ],
            )
            .map_err(sql)?;
        Ok(cx)
    }
    fn before_deadline(&self, run: &Run, now: Stamp) -> Result<()> {
        if !self.demo && run.window.entry_at.is_none_or(|e| now >= e) {
            return Err(Error::input(
                "WINDOW_CLOSED",
                "締切を過ぎたため、依頼の発行・変更はできません",
            ));
        }
        Ok(())
    }
    /// 現行依頼を返す。なければ発行し、reissue なら新しい依頼版へ切り替える。
    pub fn publish(&self, run_id: Option<&str>, reissue: bool) -> Result<V> {
        let lock = self.exchange.lock()?;
        self.collect_locked(&lock)?;
        let (run, req) = self.current()?;
        if run_id.is_some_and(|r| r != run.run_id) {
            return Err(Error::input(
                "STALE_CONTEXT",
                "指定した一次版は現行ではありません",
            ));
        }
        let cx = match req {
            Some(r) if r.state == "active" && !reissue => r.cx,
            Some(r) if r.state != "active" && !reissue => {
                return Err(Error::input(
                    "STALE_CONTEXT",
                    "分析依頼は取り消されています。再発行してください",
                ))
            }
            _ => {
                if self.demo {
                    return Err(Error::input("DEMO", "デモの依頼は固定です"));
                }
                self.exchange.withdraw(&lock)?;
                let tx = self.write()?;
                let now = self.now();
                self.before_deadline(&run, now)?;
                self.end_request(&run, "reissued", now)?;
                let cx = self.issue(&run, now)?;
                tx.commit().map_err(sql)?;
                cx
            }
        };
        let published = self.sync_publication_locked(&lock)?;
        Ok(
            json!({"context": cx, "published": published, "mcp_enabled": self.settings.mcp,
            "instruction": format!("{COMMON_INSTRUCTION}\n{MCP_INSTRUCTION}")}),
        )
    }
    fn end_request(&self, run: &Run, state: &str, now: Stamp) -> Result<()> {
        self.store
            .db
            .execute(
                "UPDATE analysis_requests SET state=?,publish='none',ended_at=? WHERE run_id=? AND state='active'",
                params![state, precise(now), run.run_id],
            )
            .map_err(sql)?;
        Ok(())
    }
    pub fn cancel_request(&self) -> Result<V> {
        self.live_only()?;
        let lock = self.exchange.lock()?;
        self.collect_locked(&lock)?;
        let (run, req) = self.usable()?;
        self.exchange.withdraw(&lock)?;
        let tx = self.write()?;
        let now = self.now();
        self.before_deadline(&run, now)?;
        self.end_request(&run, "cancelled", now)?;
        tx.commit().map_err(sql)?;
        self.sync_publication_locked(&lock)?;
        Ok(json!({"run_id": run.run_id, "snapshot_id": req.cx.snapshot_id, "state": "cancelled"}))
    }
    pub fn sync_publication(&self) -> Result<bool> {
        let lock = self.exchange.lock()?;
        self.sync_publication_locked(&lock)
    }
    /// 公開ファイルをDBの現行依頼に合わせる。食い違えば一旦止めて現行版だけを出す。
    pub(crate) fn sync_publication_locked(&self, lock: &Lock) -> Result<bool> {
        if self.demo {
            return Ok(true);
        }
        let want = match self.active()? {
            Some(run) if self.settings.mcp => {
                self.latest_request(&run)?.filter(|r| r.state == "active")
            }
            _ => None,
        };
        let now = self.exchange.context(lock).ok();
        match &want {
            Some(r) if now.as_ref() == Some(&r.cx) => {}
            Some(r) => self.exchange.publish(lock, &r.cx)?,
            None => self.exchange.withdraw(lock)?,
        }
        if let Some(r) = &want {
            self.store
                .db
                .execute(
                    "UPDATE analysis_requests SET publish='published' WHERE run_id=? AND snapshot_id=? AND publish<>'published'",
                    params![r.cx.run_id, r.cx.snapshot_id],
                )
                .map_err(sql)?;
        }
        self.retire_ended(lock)?;
        Ok(want.is_some())
    }
    /// 失効した依頼の受付は、DBに保存済みのものだけ公開領域の外へ移す。
    fn retire_ended(&self, lock: &Lock) -> Result<()> {
        for id in self.exchange.receipts()? {
            let ended: bool = self
                .store
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM ai_reviews a JOIN analysis_requests q USING(run_id,snapshot_id)
                     WHERE a.receipt_id=? AND q.state<>'active')",
                    [&id],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            if ended {
                self.exchange.retire_receipt(lock, &id)?;
            }
        }
        Ok(())
    }

    // ---- 受付の回収 ----
    pub fn collect(&self) -> Result<V> {
        let lock = self.exchange.lock()?;
        let v = self.collect_locked(&lock)?;
        self.sync_publication_locked(&lock)?;
        Ok(v)
    }
    pub(crate) fn collect_locked(&self, _lock: &Lock) -> Result<V> {
        let mut added = Vec::new();
        let mut problems = Vec::new();
        // 受付と切替が重なった場合に備え、失効済みの依頼宛ても確認する。
        let mut targets: Vec<(Issued, &str)> = Vec::new();
        if let Some(run) = self.active()? {
            if let Some(r) = self.latest_request(&run)? {
                targets.extend(CLIENTS.map(|c| (r.clone(), c)));
            }
        }
        for id in self.exchange.receipts()? {
            let part: Vec<_> = id.split('.').collect();
            let [run, snap, client] = part[..] else {
                continue;
            };
            let Some(client) = CLIENTS.into_iter().find(|c| *c == client) else {
                continue;
            };
            if !targets.iter().any(|(r, c)| r.cx.receipt_id(c) == id) {
                if let Ok(r) = self.request(run, snap) {
                    targets.push((r, client));
                }
            }
        }
        for (req, client) in targets {
            match self.collect_one(&req, client) {
                Ok(Some(state)) => added.push(json!({"receipt_id": req.cx.receipt_id(client), "state": state})),
                Ok(None) => {}
                Err(e) if e.kind == stockrank_domain::Kind::Busy => return Err(e),
                Err(e) => problems.push(json!({"receipt_id": req.cx.receipt_id(client), "code": e.code, "message": e.message})),
            }
        }
        Ok(json!({"added": added, "problems": problems}))
    }
    fn collect_one(&self, req: &Issued, client: &str) -> Result<Option<&'static str>> {
        let id = req.cx.receipt_id(client);
        let file = self.exchange.read_receipt(&req.cx, client);
        let known = self.proposal(&id)?;
        if let Some(k) = known {
            let same = matches!(&file, Ok(Some(p)) if p.review == k.review && p.received_at == k.received_at && p.channel == k.channel);
            // 退避済み（失効）の受付ファイルがないのは正常。
            let gone = matches!(&file, Ok(None)) && req.state != "active";
            if !same && !gone && k.state != "quarantined" {
                let note = file.err().map_or(
                    "受付ファイルが失われたか、内容が変わりました".into(),
                    |e| e.message,
                );
                self.store
                    .db
                    .execute(
                        "UPDATE ai_reviews SET state='quarantined',note=? WHERE receipt_id=?",
                        params![note, id],
                    )
                    .map_err(sql)?;
                self.store.audit(
                    self.now(),
                    "receipt_quarantined",
                    &json!({"receipt_id": id, "note": note}),
                )?;
            }
            return Ok(None);
        }
        let Some(packet) = (match file {
            Ok(p) => p,
            Err(e) => {
                let detail = json!({"receipt_id": id, "code": e.code});
                let seen: bool = self
                    .store
                    .db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM audit_events WHERE event='receipt_rejected' AND detail=?)",
                        [detail.to_string()],
                        |r| r.get(0),
                    )
                    .map_err(sql)?;
                if !seen {
                    self.store.audit(self.now(), "receipt_rejected", &detail)?;
                }
                return Err(e);
            }
        }) else {
            return Ok(None);
        };
        self.register(req, &packet, None).map(Some)
    }
    /// 再検査に合格した受付を登録する。合格時刻は書込権を得た後の時計で記録する。
    fn register(&self, req: &Issued, p: &Packet, document: Option<&[u8]>) -> Result<&'static str> {
        let view = preview(&req.cx, &p.review);
        let tx = self.write()?;
        let now = self.now();
        let state = if req.state != "active" {
            "stale"
        } else if req.cx.open_at(now)? {
            "ok"
        } else {
            "late"
        };
        let note = match state {
            "stale" => "失効した依頼への提案です",
            "late" => "締切後に初めて回収したため参考専用です",
            _ => "",
        };
        tx.execute(
            "INSERT INTO ai_reviews(receipt_id,run_id,snapshot_id,client,channel,model,received_at,checked_at,state,note,review,preview,document)
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                p.receipt_id,
                req.cx.run_id,
                req.cx.snapshot_id,
                p.client,
                p.channel,
                p.review.model_label,
                p.received_at,
                precise(now),
                state,
                note,
                serde_json::to_string(&p.review).or_store("提案")?,
                serde_json::to_string(&view).or_store("試算")?,
                document
            ],
        )
        .map_err(sql)?;
        for r in &p.review.reviews {
            tx.execute(
                "INSERT INTO ai_review_rows VALUES(?,?,?,?,?,?,?)",
                params![
                    p.receipt_id,
                    r.code,
                    r.decision.name(),
                    r.target_delta_bp,
                    r.trade_delta_bp,
                    r.reason,
                    serde_json::to_string(&r.sources).or_store("出典")?
                ],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        Ok(state)
    }
    fn proposal(&self, id: &str) -> Result<Option<Proposal>> {
        type T = (
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        );
        let r: Option<T> = self
            .store
            .db
            .query_row(
                "SELECT channel,model,service,received_at,checked_at,state,note,review,preview FROM ai_reviews WHERE receipt_id=?",
                [id],
                |r| {
                    Ok((
                        r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?,
                    ))
                },
            )
            .optional()
            .map_err(sql)?;
        r.map(|v| {
            Ok(Proposal {
                receipt_id: id.into(),
                channel: v.0,
                model: v.1,
                service: v.2,
                received_at: v.3,
                checked_at: v.4,
                state: v.5,
                note: v.6,
                review: serde_json::from_str(&v.7).or_store("提案")?,
                preview: serde_json::from_str(&v.8).or_store("試算")?,
            })
        })
        .transpose()
    }
    pub(crate) fn proposals(&self, cx: &Request) -> Result<BTreeMap<String, Proposal>> {
        let mut out = BTreeMap::new();
        for c in CLIENTS {
            if let Some(p) = self.proposal(&cx.receipt_id(c))? {
                out.insert(c.to_string(), p);
            }
        }
        Ok(out)
    }
    /// 実際に使ったサービス名の任意の記録。本人確認には使わない。
    pub fn label_service(&self, receipt: &str, service: &str) -> Result<V> {
        let n = service.chars().count();
        if !(1..=80).contains(&n) {
            return Err(Error::input("SERVICE", "サービス名は1〜80文字です"));
        }
        let n = self
            .store
            .db
            .execute(
                "UPDATE ai_reviews SET service=? WHERE receipt_id=?",
                [service, receipt],
            )
            .map_err(sql)?;
        if n == 0 {
            return Err(Error::input("UNKNOWN_RECEIPT", "受付がありません"));
        }
        Ok(json!({"receipt_id": receipt, "service": service}))
    }

    // ---- Markdown ----
    pub fn export_md(&self, output: &Path, overwrite: bool) -> Result<V> {
        if output.symlink_metadata().is_ok() && !overwrite {
            return Err(Error::input(
                "EXISTS",
                "既存のファイルがあります。上書きする場合は明示してください",
            ));
        }
        // MCPが無効でも、DB内だけに依頼を発行して出力できる。
        let v = self.publish(None, false)?;
        let cx: Request = serde_json::from_value(v["context"].clone()).or_store("分析依頼")?;
        write_file(output, export_markdown(&cx).as_bytes(), overwrite)?;
        Ok(json!({"output": output, "run_id": cx.run_id, "snapshot_id": cx.snapshot_id}))
    }
    pub fn export_name(&self) -> Result<String> {
        let (run, req) = self.current()?;
        let snap = req.map_or("r01".into(), |r| r.cx.snapshot_id);
        Ok(format!("AI分析依頼_{}_{snap}.md", run.day.format("%Y%m%d")))
    }
    pub fn import_md(
        &self,
        input: &Path,
        slot: &str,
        queue: bool,
        expected: Option<&str>,
    ) -> Result<V> {
        if !CLIENTS.contains(&slot) {
            return Err(Error::input("SLOT", "比較枠はcodexまたはclaudeです"));
        }
        let mut raw = Vec::new();
        fs::File::open(input)
            .and_then(|f| f.take(MAX_MARKDOWN as u64 + 1).read_to_end(&mut raw))
            .or_input("取込ファイル")?;
        let value = parse_markdown(&raw)?;
        let lock = self.exchange.lock()?;
        self.collect_locked(&lock)?;
        let (_, req) = self.usable()?;
        let review = check_review(&req.cx, &value)?;
        let digest = sha256(
            format!(
                "{}\n{slot}\n{}",
                serde_json::to_string(&req.cx).or_store("分析依頼")?,
                sha256(&raw)
            )
            .as_bytes(),
        );
        if !queue {
            return Ok(
                json!({"digest": digest, "slot": slot, "channel": "markdown", "preview": preview(&req.cx, &review),
                "review": review, "open": req.cx.open_at(self.now())?, "context": req.cx}),
            );
        }
        if expected != Some(digest.as_str()) {
            return Err(Error::input(
                "CHANGED",
                "事前検査の後に内容が変わりました。もう一度確認してください",
            ));
        }
        let receipt = self.exchange.submit(
            &lock,
            &req.cx,
            slot,
            "markdown",
            &review,
            self.clock.as_ref(),
            || {
                if self.usable()?.1.cx == req.cx {
                    Ok(())
                } else {
                    Err(Error::input("STALE_CONTEXT", "受付中に依頼が変わりました"))
                }
            },
        )?;
        if self.proposal(&receipt.receipt_id)?.is_none() {
            if let Some(p) = self.exchange.read_receipt(&req.cx, slot)? {
                self.register(
                    &req,
                    &p,
                    (p.channel == "markdown").then_some(raw.as_slice()),
                )?;
            }
        }
        Ok(json!(receipt))
    }

    // ---- 締切の固定 ----
    /// 締切到来済みの日を古い順に一度だけ固定する。現在の画面や未回収ファイルは判断に使わない。
    pub fn close_due(&self) -> Result<Vec<V>> {
        self.settle(false)
    }
    pub(crate) fn hold_due(&self) -> Result<usize> {
        Ok(self.settle(true)?.len())
    }
    fn settle(&self, hold: bool) -> Result<Vec<V>> {
        self.live_only()?;
        let _lock = self.exchange.lock()?;
        let first: Option<String> = self
            .store
            .db
            .query_row(
                "SELECT min(day) FROM run_history WHERE mode='live'",
                [],
                |r| r.get(0),
            )
            .map_err(sql)?;
        let Some(first) = first else {
            return Ok(vec![]);
        };
        let last_source: String = self
            .store
            .db
            .query_row(
                "SELECT r.source FROM run_history h JOIN runs r ON r.run_id=h.new_run WHERE h.mode='live' ORDER BY h.seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .map_err(sql)?;
        let cal = self.store.calendar(&last_source)?;
        let mut out = Vec::new();
        for day in cal
            .business()
            .into_iter()
            .filter(|d| d.to_string() >= first)
        {
            let fixed: bool = self
                .store
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM evaluation_sets WHERE day=?)",
                    [day.to_string()],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            if fixed {
                continue;
            }
            let Ok(w) = cal.window(day) else { break };
            let Some(entry) = w.entry_at else { continue };
            let tx = self.write()?;
            let now = self.now();
            if now < entry {
                break;
            }
            let v = self.fix_day(&day.to_string(), entry, now, hold)?;
            tx.commit().map_err(sql)?;
            out.push(v);
        }
        Ok(out)
    }
    fn fix_day(&self, day: &str, entry: Stamp, now: Stamp, hold: bool) -> Result<V> {
        let db = &self.store.db;
        let mut q = db
            .prepare("SELECT seq,new_run,decided_at FROM run_history WHERE mode='live' AND day=? ORDER BY seq DESC")
            .map_err(sql)?;
        let history: Vec<(i64, String, String)> = q
            .query_map([day], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(sql)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sql)?;
        let run = history.into_iter().find(|h| before(&h.2, entry));
        let state = match (&run, hold) {
            (_, true) => "held",
            (None, _) => "none",
            _ => "fixed",
        };
        let Some((seq, run, _)) = run.filter(|_| !hold) else {
            db.execute(
                "INSERT INTO evaluation_sets VALUES(?,?,NULL,NULL,NULL,NULL,'[]','[]',?,?)",
                params![day, state, precise(entry), precise(now)],
            )
            .map_err(sql)?;
            return Ok(json!({"day": day, "state": state}));
        };
        let open = entry.date_naive().and_time(hm(8, 0));
        let mut q = db
            .prepare("SELECT id,kind,snapshot_id,decided_at FROM selection_versions WHERE seq=? ORDER BY id DESC")
            .map_err(sql)?;
        let picks: Vec<(i64, String, Option<String>, String)> = q
            .query_map([seq], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(sql)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sql)?;
        let pick = picks.into_iter().find(|p| {
            stockrank_domain::time::parse_stamp(&p.3)
                .is_ok_and(|t| t.naive_local() >= open && t < entry)
        });
        let ai = pick.as_ref().filter(|p| p.1 == "ai");
        let compare = match ai {
            Some(p) => p.2.clone(),
            None => self
                .requests(&run)?
                .into_iter()
                .rfind(|r| {
                    r.seq == seq
                        && before(&r.created_at, entry)
                        && r.ended_at.as_ref().is_none_or(|e| !before(e, entry))
                })
                .map(|r| r.cx.snapshot_id),
        };
        let mut receipts = Vec::new();
        if let Some(s) = &compare {
            for p in self.proposals(&self.request(&run, s)?.cx)?.into_values() {
                if p.state == "ok" && before(&p.checked_at, entry) {
                    receipts.push(p.receipt_id);
                }
            }
        }
        let rows = match ai {
            Some(p) => self.selection_rows(p.0)?,
            None => self.predictions(&run)?,
        };
        let order: Vec<_> = rows
            .iter()
            .filter(|r| r.rank.is_some())
            .map(|r| &r.code)
            .collect();
        db.execute(
            "INSERT INTO evaluation_sets VALUES(?,'fixed',?,?,?,?,?,?,?,?)",
            params![
                day,
                run,
                seq,
                pick.as_ref().map(|p| p.0),
                compare,
                json!(receipts).to_string(),
                json!(order).to_string(),
                precise(entry),
                precise(now)
            ],
        )
        .map_err(sql)?;
        Ok(
            json!({"day": day, "state": "fixed", "run_id": run, "selection_id": pick.map(|p| p.0), "compare_snapshot": compare, "receipts": receipts}),
        )
    }
}

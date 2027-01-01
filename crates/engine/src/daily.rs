use crate::{
    data::{plan_range, retryable},
    primary::{forecast_with, Forecast, Training, NEEDED},
    App,
};
use chrono::{Duration, NaiveDate};
use rusqlite::{params, OptionalExtension, Row};
use serde_json::{json, Value as V};
use std::path::Path;
use stockrank_domain::{
    sha256,
    time::{at, hm, parse_stamp, precise, Stamp},
    Calendar, Context, Error, Result, Settings, Window, ALGORITHM,
};
use stockrank_market_data::MarketDataSource;
use stockrank_store::{sql, Part};

#[derive(Clone, Debug)]
pub struct Run {
    pub run_id: String,
    pub mode: String,
    pub day: NaiveDate,
    pub decided_at: String,
    pub source: String,
    pub settings: Settings,
    pub window: Window,
    /// 直近の有効化の切替連番。有効化されていなければ0。
    pub seq: i64,
}
pub struct Draft<'a> {
    pub run_id: String,
    pub day: NaiveDate,
    pub source: &'a str,
    pub settings: &'a Settings,
    pub window: &'a Window,
    pub snapshot: Option<(String, Vec<(&'static str, Part)>)>,
    pub forecast: &'a Forecast,
    pub quality: V,
    pub models: bool,
}
#[derive(Default)]
pub struct DailyOptions<'a> {
    pub dir: Option<&'a Path>,
    pub scheduled: bool,
    pub retry: bool,
}
const RUN: &str = "SELECT r.run_id,r.mode,r.day,r.decided_at,r.source,r.settings,r.context,
  coalesce((SELECT max(seq) FROM run_history h WHERE h.new_run=r.run_id),0) FROM runs r";
type Raw = (String, String, String, String, String, String, String, i64);
fn raw(r: &Row<'_>) -> rusqlite::Result<Raw> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
    ))
}
fn run(v: Raw) -> Result<Run> {
    Ok(Run {
        run_id: v.0,
        mode: v.1,
        day: v.2.parse().or_store("基準日")?,
        decided_at: v.3,
        source: v.4,
        settings: serde_json::from_str(&v.5).or_store("設定")?,
        window: serde_json::from_str(&v.6).or_store("取引時刻")?,
        seq: v.7,
    })
}
impl App {
    pub fn run(&self, id: &str) -> Result<Run> {
        let v = self
            .store
            .db
            .query_row(&format!("{RUN} WHERE r.run_id=?"), [id], raw)
            .optional()
            .map_err(sql)?;
        run(v.ok_or_else(|| Error::input("UNKNOWN_RUN", format!("一次版{id}はありません")))?)
    }
    /// 最新の基準日で有効な一次版。
    pub fn active(&self) -> Result<Option<Run>> {
        let sql_text = format!("{RUN} JOIN active_runs a ON a.run_id=r.run_id WHERE a.mode=? ORDER BY a.day DESC LIMIT 1");
        self.store
            .db
            .query_row(&sql_text, [self.mode()], raw)
            .optional()
            .map_err(sql)?
            .map(run)
            .transpose()
    }
    pub fn active_on(&self, day: NaiveDate) -> Result<Option<String>> {
        self.store
            .db
            .query_row(
                "SELECT run_id FROM active_runs WHERE mode=? AND day=?",
                params![self.mode(), day.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)
    }

    pub fn daily(&self, opt: DailyOptions<'_>) -> Result<V> {
        self.live_only()?;
        self.recover()?;
        if opt.retry && !self.retry_wanted()? {
            return Ok(json!({"status": "unchanged", "message": "再確認が必要な処理はありません"}));
        }
        let source = self.settings.source.clone();
        if source == "jquants-free" {
            return Err(Error::input(
                "FREE_PLAN",
                "J-Quants Freeは過去検証専用です。現時点の候補は作成できません",
            ));
        }
        let _lock = self.job_lock()?;
        self.check_space()?;
        self.job("daily", None, || {
            if source == "csv" {
                if let Some(d) = opt.dir {
                    self.import_dir(d, false)?;
                } else if !self.settings.import_dir.is_empty() {
                    self.import_ready(Path::new(&self.settings.import_dir))?;
                }
                self.daily_from(None, &opt)
            } else if source == "db" {
                self.daily_from(Some(&mut self.price_db()?), &opt)
            } else {
                self.daily_from(Some(&mut self.api()?), &opt)
            }
        })
    }
    /// 強制終了で「実行中」のまま残った処理を中断として記録する。本当に実行中なら何もしない。
    fn detect_interrupted(&self) -> Result<()> {
        let n: i64 = self
            .store
            .db
            .query_row(
                "SELECT count(*) FROM jobs WHERE status='running'",
                [],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if n == 0 {
            return Ok(());
        }
        match self.job_lock() {
            Err(e) if e.kind != stockrank_domain::Kind::Busy => Err(e),
            _ => Ok(()),
        }
    }
    fn retry_wanted(&self) -> Result<bool> {
        let last: Option<(String, Option<String>, String)> = self
            .store
            .db
            .query_row(
                "SELECT status,code,started_at FROM jobs WHERE kind='daily' ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(sql)?;
        let today = self.now().date_naive().to_string();
        Ok(last.is_some_and(|(status, code, at)| {
            at.starts_with(&today)
                && (status == "interrupted"
                    || status == "failed" && code.is_some_and(|c| retryable(&c)))
        }))
    }
    /// 取得から一次確定まで。api があれば不足分を取得する。
    pub(crate) fn daily_from(
        &self,
        api: Option<&mut dyn MarketDataSource>,
        opt: &DailyOptions<'_>,
    ) -> Result<(V, Option<String>)> {
        let source = self.settings.source.as_str();
        let now = self.now();
        let today = now.date_naive();
        let p = self.progress.as_ref();
        let mut api = api;
        if let Some(a) = api.as_deref_mut() {
            let from = (today - Duration::days(520)).max(plan_range(today, false).0);
            let parts = a.calendar(from, today + Duration::days(30))?;
            let tx = self.write()?;
            self.store
                .insert_parts(source, &a.origin(), "", now, &parts)?;
            tx.commit().map_err(sql)?;
        }
        let cal = self.store.calendar(source)?;
        let mut t = cal.target_day(now, self.settings.minute)?;
        if let Some(a) = self.active()? {
            // 設定時刻を遅くしても、確定済みの基準日より前へは戻さない。
            t = t.max(a.day.min(today));
        }
        self.store
            .db
            .execute(
                "UPDATE jobs SET day=? WHERE id=(SELECT max(id) FROM jobs)",
                [t.to_string()],
            )
            .map_err(sql)?;
        let all: Vec<_> = cal.business().into_iter().filter(|d| *d <= t).collect();
        if all.len() < NEEDED {
            return Err(Error::calc(
                "HISTORY",
                format!("{NEEDED}営業日の履歴が必要です（{}営業日）", all.len()),
            ));
        }
        let days = &all[all.len() - NEEDED..];
        if opt.scheduled && t < today && self.active_on(t)?.is_some() {
            self.reconcile()?;
            return Ok((
                json!({"status": "unchanged", "message": "休場日または確定済みのため再計算しません", "day": t}),
                None,
            ));
        }
        if let Some(a) = api {
            self.fetch(a, days[0], t, today + Duration::days(30), p)?;
            if self.settings.financials && source != "db" {
                for n in 0..7 {
                    p.tick("financials", Some(n), Some(7))?;
                    let d = today - Duration::days(6 - n as i64);
                    let records = a.financials(d, p)?;
                    self.save_events(&records, Some(d), false)?;
                }
            }
        }
        let window = cal.window(t)?;
        cal.require(days[0], window.eval_day)?;
        p.tick("reconcile", None, None)?;
        let evaluated = self.reconcile()?;
        let mut l = self.load_latest(source, &self.settings, days)?;
        if !l.master.contains_key(&t) || !l.bars.contains_key(&t) {
            return Err(Error::fetch(
                "NOT_READY",
                format!("{t}の銘柄一覧または日足が未到着です"),
            ));
        }
        let first = l.bars.keys().next().copied();
        if first.is_some_and(|f| f > days[0]) {
            let n = days
                .iter()
                .filter(|d| first.is_some_and(|f| **d >= f))
                .count();
            return Err(Error::calc(
                "HISTORY",
                format!("{NEEDED}営業日の履歴が必要です（{n}営業日分）"),
            ));
        }
        // 取得済みの資料で過去の発表日を復元する。寄り付き後の材料は含めない。
        let cutoff = self
            .now()
            .min(window.entry_at.unwrap_or(window.news_cutoff) - Duration::microseconds(1));
        let mut cutoffs: Vec<_> = days
            .iter()
            .map(|&d| at(d, hm(18, self.settings.minute)))
            .collect();
        cutoffs[NEEDED - 1] = cutoff;
        let book = self.event_book(&cutoffs, self.settings.financials, true, Some(cutoff))?;
        let events = &book.days[NEEDED - 1];
        if self.settings.financials && events.last_financial.is_none() {
            return Err(Error::calc(
                "NO_FINANCIALS",
                "決算・業績予想の履歴がありません。財務情報を取得してください",
            ));
        }
        book.annotate(&mut l.market, 0);
        let f = forecast_with(
            &l.market,
            NEEDED - 1,
            &self.settings,
            p,
            events,
            &mut Training::default(),
        )?;
        let mut quality = json!(l.market.quality.last());
        quality["events"] = events.summary();
        quality["event_digest"] = json!(book.digest);
        quality["event_cutoff"] = json!(precise(cutoff));
        let used = self.used(source, &l, days, window.eval_day)?;
        let mut text = format!("events:{}\n", book.digest);
        for (kind, part) in &used {
            text += &format!("{kind}:{}:{}\n", part.day, part.sha);
        }
        let snapshot = format!("m{}", &sha256(format!("{source}\n{text}").as_bytes())[..24]);
        let run_id = run_id(t, &snapshot, &self.settings, &window, &cal);
        p.tick("save", None, None)?;
        let (status, id) = self.activate(&Draft {
            run_id,
            day: t,
            source,
            settings: &self.settings,
            window: &window,
            snapshot: Some((snapshot, used)),
            quality,
            forecast: &f,
            models: true,
        })?;
        Ok((
            json!({"status": status, "run_id": id, "day": t, "candidates": f.rows.iter().filter(|r| r.rank.is_some()).count(), "evaluated_runs": evaluated, "events": events.summary()}),
            Some(id),
        ))
    }
    /// 一次版を保存し、締切前なら表示対象を切り替える。
    pub(crate) fn activate(&self, d: &Draft<'_>) -> Result<(&'static str, String)> {
        let old = self.active_on(d.day)?;
        if old.as_deref() == Some(d.run_id.as_str()) {
            return Ok(("unchanged", d.run_id.clone()));
        }
        let entry = d.window.entry_at.ok_or_else(|| {
            Error::input(
                "SESSION",
                format!(
                    "{}の取引開始時刻が不明です。設定で日別の取引時刻を登録してください",
                    d.window.buy_day
                ),
            )
        })?;
        let lock = self.exchange.lock()?;
        if !self.demo {
            self.collect_locked(&lock)?;
            self.exchange.withdraw(&lock)?;
        }
        let tx = self.write()?;
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE run_id=?)",
                [&d.run_id],
                |r| r.get(0),
            )
            .map_err(sql)?;
        // 判定時刻は書込権を得た後に読む。締切後の版は検証用とし、有効化しない。
        let now = self.now();
        let late = !self.demo && now >= entry;
        if !exists {
            self.insert_run(d, now, late)?;
        }
        if !late {
            tx.execute(
                "UPDATE analysis_requests SET state='superseded',publish='none',ended_at=? WHERE state='active' AND run_id IN (SELECT run_id FROM runs WHERE mode=?)",
                params![precise(now), self.mode()],
            )
            .map_err(sql)?;
            tx.execute(
                "INSERT INTO run_history(mode,day,old_run,new_run,decided_at) VALUES(?,?,?,?,?)",
                params![self.mode(), d.day.to_string(), old, d.run_id, precise(now)],
            )
            .map_err(sql)?;
            tx.execute(
                "INSERT INTO active_runs VALUES(?,?,?,?) ON CONFLICT(mode,day) DO UPDATE SET run_id=excluded.run_id,seq=excluded.seq",
                params![self.mode(), d.day.to_string(), d.run_id, tx.last_insert_rowid()],
            )
            .map_err(sql)?;
            if self.settings.mcp || self.demo {
                if let Err(e) = self.issue(&self.run(&d.run_id)?, now) {
                    self.store.audit(
                        now,
                        "request_skipped",
                        &json!({"run_id": d.run_id, "reason": e.message}),
                    )?;
                }
            }
        }
        tx.commit().map_err(sql)?;
        // 公開の失敗は一次結果と切り離し、次回の起動時に照合し直す。
        if let Err(e) = self.sync_publication_locked(&lock) {
            self.store.audit(
                self.now(),
                "publish_failed",
                &json!({"code": e.code, "message": e.message}),
            )?;
        }
        Ok((if late { "late" } else { "ok" }, d.run_id.clone()))
    }
    fn insert_run(&self, d: &Draft<'_>, now: Stamp, late: bool) -> Result<()> {
        let db = &self.store.db;
        if let Some((id, used)) = &d.snapshot {
            self.store.save_snapshot(id, d.source, used, now)?;
        }
        let n = d.forecast.rows.iter().filter(|r| r.rank.is_some()).count();
        let text = |v: &V| v.to_string();
        db.execute(
            "INSERT INTO runs VALUES(?,?,?,?,?,?,?,'ok',?,?,?,?,?,?,?,?,'[]')",
            params![
                d.run_id,
                if late { "late" } else { self.mode() },
                d.day.to_string(),
                d.window.buy_day.to_string(),
                d.window.eval_day.to_string(),
                d.window.entry_at.map(precise),
                precise(now),
                d.source,
                d.snapshot.as_ref().map(|s| &s.0),
                text(&json!(d.settings)),
                env!("CARGO_PKG_VERSION"),
                n as i64,
                text(&json!(d.window)),
                text(&json!(d.forecast.exclusions)),
                text(&d.quality),
            ],
        )
        .map_err(sql)?;
        if d.models {
            for (kind, m) in ["A", "B"].iter().zip(&d.forecast.models) {
                db.execute(
                    "INSERT INTO models VALUES(?,?,?)",
                    params![d.run_id, kind, text(&json!(m))],
                )
                .map_err(sql)?;
            }
        }
        let mut q = db
            .prepare_cached("INSERT INTO predictions VALUES(?,?,?,?,?,?)")
            .map_err(sql)?;
        for (i, r) in d.forecast.rows.iter().enumerate() {
            let body = serde_json::to_string(r).or_store("予測")?;
            q.execute(params![d.run_id, r.code, i as i64, r.rank, r.reason, body])
                .map_err(sql)?;
        }
        Ok(())
    }
    /// 起動時の補完。未固定日の解決、受付回収、公開状態の照合を行う。
    pub fn recover(&self) -> Result<V> {
        if self.demo {
            return self.collect();
        }
        self.detect_interrupted()?;
        let closed = self.close_due()?;
        let collected = self.collect()?;
        self.sync_publication()?;
        Ok(json!({"closed": closed, "collected": collected}))
    }
    pub fn entry_passed(&self, r: &Run) -> bool {
        !self.demo && r.window.entry_at.is_some_and(|e| self.now() >= e)
    }
}
/// 使用データ・暦・取引時刻・条件・計算方式から作る識別子。取得日時は含めない。
fn run_id(t: NaiveDate, snapshot: &str, cfg: &Settings, w: &Window, cal: &Calendar) -> String {
    let key = format!(
        "{snapshot}\n{}\n{w:?}\n{:?}\n{ALGORITHM}",
        cfg.fingerprint(),
        cal.session(t)
    );
    format!("d{}-{}", t.format("%Y%m%d"), &sha256(key.as_bytes())[..20])
}
pub(crate) fn before(at: &str, limit: Stamp) -> bool {
    parse_stamp(at).is_ok_and(|t| t < limit)
}

use crate::{
    data::Loaded,
    outcome::{evaluate, metrics, six_days, summarize},
    primary::{forecast, NEEDED},
    App,
};
use chrono::NaiveDate;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value as V};
use stockrank_domain::{
    time::{at, hm, precise},
    Context, Error, Result,
};
use stockrank_store::{sql, Parts};

#[derive(Clone, Debug, Default)]
pub struct BacktestOptions {
    pub from: String,
    pub to: String,
    pub top: usize,
    pub fee_bp: Option<u32>,
    /// 日次変動率の下限。省略時は設定値
    pub min_sigma: Option<f64>,
    /// 条件を選ぶ期間の最終基準日。以後5営業日を空けて評価期間とする。
    pub select_until: Option<String>,
}
impl App {
    /// 検証できる最初と最後の基準日。
    pub fn backtest_range(&self) -> Result<Option<(NaiveDate, NaiveDate)>> {
        let source = &self.settings.source;
        let bars = self.store.parts(source, "bars", None)?;
        let (Some(first), Some(last)) = (bars.keys().next(), bars.keys().next_back()) else {
            return Ok(None);
        };
        let days: Vec<_> = self
            .store
            .calendar(source)?
            .business()
            .into_iter()
            .filter(|d| d >= first && d <= last)
            .collect();
        Ok((days.len() >= NEEDED + 5).then(|| (days[NEEDED - 1], days[days.len() - 6])))
    }
    /// 各基準日の時点に戻って学習と推論をやり直す。実運用の版と交換先には触れない。
    pub fn backtest(&self, opt: &BacktestOptions) -> Result<V> {
        self.live_only()?;
        if opt.top == 0 {
            return Err(Error::input("TOP", "上位件数は正の整数です"));
        }
        let mut cfg = self.settings.clone();
        if let Some(f) = opt.fee_bp {
            cfg.fee_bp = f;
        }
        if let Some(v) = opt.min_sigma {
            cfg.min_sigma = v;
        }
        cfg.validate()?;
        let day = |s: &str| s.parse::<NaiveDate>().or_input("日付");
        let (from, to) = (day(&opt.from)?, day(&opt.to)?);
        let split = opt.select_until.as_deref().map(day).transpose()?;
        let (first, last) = self.backtest_range()?.ok_or_else(|| {
            Error::calc(
                "HISTORY",
                format!("過去検証には{}営業日の履歴が必要です", NEEDED + 5),
            )
        })?;
        if from > to || from < first || to > last {
            return Err(Error::input(
                "RANGE",
                format!("検証できる基準日は{first}から{last}までです"),
            ));
        }
        let source = cfg.source.clone();
        let cal = self.store.calendar(&source)?;
        let all = cal.business();
        let a = all.partition_point(|d| *d < from);
        let b = all.partition_point(|d| *d <= to);
        if a == b {
            return Err(Error::input("RANGE", "期間内に営業日がありません"));
        }
        cal.require(all[a + 1 - NEEDED], all[b + 4])?;
        let days = &all[a + 1 - NEEDED..b + 5];
        let base = self.load_latest(&source, &cfg, days)?;
        let mut old: Option<Loaded> = None;
        let mut rows = Vec::new();
        let mut later = 0;
        for i in a..b {
            self.progress
                .tick("backtest", Some((i - a) as u64), Some((b - a) as u64))?;
            let t = all[i];
            let window = &all[i + 1 - NEEDED..=i];
            let as_of = self.known_at(t)?;
            let master = self.store.parts(&source, "master", Some(&as_of))?;
            let bars = self.store.parts(&source, "bars", Some(&as_of))?;
            let retro = window
                .iter()
                .filter(|d| {
                    [&master, &bars]
                        .iter()
                        .any(|p| p.get(d).is_some_and(|p| p.fetched_at > as_of))
                })
                .count();
            later += usize::from(retro > 0);
            let same = |x: &Parts, y: &Parts| {
                window
                    .iter()
                    .all(|d| x.get(d).map(|p| p.import_id) == y.get(d).map(|p| p.import_id))
            };
            let latest = same(&master, &base.master) && same(&bars, &base.bars);
            // 当時の版が最新版と異なる場合だけ、その版で読み直す。
            let (m, idx) = if latest {
                (&base.market, base.market.index(t))
            } else {
                old = Some(self.load(&source, &cfg, window, master, bars)?);
                (&old.as_ref().unwrap().market, Some(NEEDED - 1))
            };
            let idx = idx.ok_or_else(|| Error::calc("RANGE", "基準日を特定できません"))?;
            match forecast(m, idx, &cfg, self.progress.as_ref()) {
                Ok(f) => {
                    let six = six_days(&cal, t)?;
                    let k = base.market.index(t).unwrap_or(0);
                    let out = evaluate(
                        &f.rows,
                        &base.market,
                        k,
                        &six,
                        self.now().date_naive(),
                        cfg.fee(),
                    );
                    let universe: Vec<_> = f.rows.iter().map(|r| r.code.clone()).collect();
                    let top: Vec<_> = f
                        .rows
                        .iter()
                        .filter(|r| r.rank.is_some())
                        .take(opt.top)
                        .map(|r| json!({"code": r.code, "name": r.name, "rank": r.rank, "score": r.score, "net": r.net,
                            "target": r.target, "outcome": out.get(&r.code)}))
                        .collect();
                    rows.push(json!({"day": t, "status": "ok", "training_rows": [f.models[0].rows, f.models[1].rows],
                        "retro_days": retro, "metrics": metrics(&f.rows, &out, &universe, opt.top), "top": top}));
                }
                Err(e) if e.kind == stockrank_domain::Kind::Cancelled => return Err(e),
                Err(e) => rows.push(
                    json!({"day": t, "status": "計算不能", "code": e.code, "message": e.message}),
                ),
            }
        }
        drop(old);
        let pick = |f: &dyn Fn(NaiveDate) -> bool| {
            let v: Vec<_> = rows
                .iter()
                .filter(|r| {
                    r["day"]
                        .as_str()
                        .and_then(|d| d.parse().ok())
                        .is_some_and(f)
                })
                .filter_map(|r| r.get("metrics").cloned())
                .collect();
            summarize(&v)
        };
        let gap = split.map(|s| cal.after(s, 5)).transpose()?;
        let params = json!({"from": from, "to": to, "top": opt.top, "select_until": split, "source": source,
            "conditions": cfg.fingerprint()});
        let explored: bool = self
            .store
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM backtests WHERE json_extract(params,'$.to')>=?1 AND json_extract(params,'$.from')<=?2
                 AND json_extract(params,'$.conditions')<>?3)",
                params![gap.unwrap_or(from).to_string(), to.to_string(), cfg.fingerprint()],
                |r| r.get(0),
            )
            .map_err(sql)?;
        let mut body = json!({
            "params": params, "days": rows, "computed": rows.iter().filter(|r| r["status"] == "ok").count(),
            "later_version_days": later, "exploratory": explored, "summary": pick(&|_| true),
            "note": "後から取得したデータを使った日は、当時の配信内容を完全には再現できません",
        });
        if let (Some(s), Some(g)) = (split, gap) {
            body["selection_period"] = pick(&|d| d <= s);
            body["evaluation_period"] = pick(&|d| d > g);
        }
        let tx = self.write()?;
        tx.execute(
            "INSERT INTO backtests(at,params,body) VALUES(?,?,?)",
            params![precise(self.now()), params.to_string(), body.to_string()],
        )
        .map_err(sql)?;
        body["id"] = json!(tx.last_insert_rowid());
        tx.commit().map_err(sql)?;
        Ok(body)
    }
    /// 当時の一次確定時刻。実行していない日は設定した定時。
    fn known_at(&self, t: NaiveDate) -> Result<String> {
        let at_run: Option<String> = self
            .store
            .db
            .query_row(
                "SELECT min(decided_at) FROM run_history WHERE mode='live' AND day=?",
                [t.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?
            .flatten();
        Ok(at_run.unwrap_or_else(|| precise(at(t, hm(18, self.settings.minute)))))
    }
}

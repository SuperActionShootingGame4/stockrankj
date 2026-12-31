use crate::{
    events::DayEvents,
    outcome::{evaluate, six_days},
    plan::Plan,
    portfolio::{simulate, Orders},
    primary::{forecast_with, Training},
    validation::{comparisons, measure, period},
    App,
};
use chrono::NaiveDate;
use rusqlite::params;
use serde_json::{json, Value as V};
use stockrank_domain::{
    sha256,
    time::{at, hm, parse_stamp, precise, Stamp},
    Calendar, Error, Kind, Ranking, Result, Settings,
};
use stockrank_market_data::Market;
use stockrank_store::{sql, Parts};

fn method(cfg: &Settings) -> &'static str {
    match (cfg.ranking, cfg.financials) {
        (Ranking::Legacy, false) => "legacy",
        (Ranking::Separate, false) => "separate",
        (Ranking::Legacy, true) => "legacy_financials",
        (Ranking::Separate, true) => "separate_financials",
    }
}
fn variants(plan: &Plan, available: bool) -> Vec<Settings> {
    if !plan.opt.compare {
        return vec![plan.cfg.clone()];
    }
    let mut v = Vec::new();
    for financials in [false, true] {
        if financials && !available {
            continue;
        }
        for ranking in [Ranking::Legacy, Ranking::Separate] {
            v.push(Settings {
                ranking,
                financials,
                ..plan.cfg.clone()
            });
        }
    }
    v
}

struct TestDay<'a> {
    market: &'a Market,
    index: usize,
    actual: &'a Market,
    actual_index: usize,
    calendar: &'a Calendar,
    events: &'a DayEvents,
}
impl App {
    fn test_day(
        &self,
        input: TestDay<'_>,
        plan: &Plan,
        methods: &[Settings],
        training: &mut Training,
    ) -> Result<(V, Orders)> {
        let TestDay {
            market,
            index,
            actual,
            actual_index,
            calendar,
            events,
        } = input;
        let t = market.days[index];
        let opt = &plan.opt;
        // 比較対象も含めて、全方式の順位を先に固定する。売買実績はその後に照合。
        let forecasts: Vec<_> = methods
            .iter()
            .map(|cfg| forecast_with(market, index, cfg, self.progress.as_ref(), events, training))
            .collect::<Result<_>>()?;
        let source = methods
            .iter()
            .position(|cfg| method(cfg) == method(&plan.cfg))
            .ok_or_else(|| Error::calc("METHOD", "検証方式がありません"))?;
        let f = &forecasts[source];
        let orders: Orders = f
            .rows
            .iter()
            .filter(|r| r.rank.is_some())
            .take(opt.top)
            .map(|r| (r.code.clone(), r.close))
            .collect();
        let out = evaluate(
            &f.rows,
            actual,
            actual_index,
            &six_days(calendar, t)?,
            self.now().date_naive(),
            plan.cfg.fee(),
        );
        let top: Vec<_> = f
            .rows
            .iter()
            .filter(|r| r.rank.is_some())
            .take(opt.top)
            .map(|r| {
                json!({"code":r.code,"name":r.name,"rank":r.rank,"score":r.score,"net":r.net,
                "target":r.target,"review":r.review,"sigma":r.sigma,"outcome":out.get(&r.code)})
            })
            .collect();
        let mut comparison = json!({});
        for (cfg, forecast) in methods.iter().zip(&forecasts) {
            comparison[method(cfg)] = measure(forecast, &out, cfg, opt.top);
        }
        let mut day = json!({"day":t,"status":"ok","training_rows":[f.models[0].rows,f.models[1].rows],
            "metrics":comparison[method(&plan.cfg)],"top":top,"events":events.summary()});
        if opt.compare {
            day["comparison"] = comparison;
        }
        Ok((day, orders))
    }

    /// 各日の学習はt−5まで。別の入力版には学習日の集計を流用しない。
    pub(crate) fn execute_plan(&self, id: i64, plan: Plan) -> Result<V> {
        let opt = &plan.opt;
        let cfg = &plan.cfg;
        let source = &cfg.source;
        let cal = self.store.calendar(source)?;
        let all = cal.business();
        let a = all.partition_point(|d| *d < plan.from);
        let b = all.partition_point(|d| *d <= plan.to);
        if a == b {
            return Err(Error::input("RANGE", "期間内に営業日がありません"));
        }
        let start = a + 1 - plan.needed();
        cal.require(all[start], all[b + 4])?;
        let days = &all[start..b + 5];
        let eval_at = all[a..b].partition_point(|d| *d < plan.eval_from);
        let selection_end = plan.split.map(|s| all[a..b].partition_point(|d| *d <= s));
        if eval_at >= b - a || selection_end.is_some_and(|n| n == 0 || n + 5 != eval_at) {
            return Err(Error::input(
                "SPLIT",
                "営業日が変わったため期間分割を確認してください",
            ));
        }
        let cutoffs: Vec<_> = all[start..b]
            .iter()
            .map(|&t| self.known_at(t, cfg))
            .collect::<Result<_>>()?;
        if cutoffs.windows(2).any(|w| w[0] >= w[1]) {
            return Err(Error::input(
                "CUTOFF",
                "基準日の確定時刻が時系列順ではありません",
            ));
        }
        let book = self.event_book(
            &cutoffs,
            cfg.financials || opt.compare,
            opt.reconstruct_events,
            None,
        )?;
        let end = &book.days[b - 1 - start];
        let available = end.last_financial.is_some();
        if cfg.financials && !available {
            return Err(Error::calc("NO_FINANCIALS","検証時点で使用できる決算・業績予想がありません。後日取得の開示は復元を指定してください"));
        }
        let methods = variants(&plan, available);
        let names: Vec<_> = methods.iter().map(method).collect();
        let mut base = self.load_latest(source, cfg, days)?;
        book.annotate(&mut base.market, 0);
        let mut versions = String::new();
        for (kind, part) in self.used(source, &base, days, all[b + 4])? {
            versions += &format!("{kind}:{}:{}\n", part.day, part.sha);
        }
        let mut cache = Training::with_window(plan.window);
        let mut rows = Vec::with_capacity(b - a);
        let mut orders = Vec::with_capacity(b - a);
        let mut later = 0;
        let mut later_events = 0;
        for i in a..b {
            self.progress
                .tick("backtest", Some((i - a) as u64), Some((b - a) as u64))?;
            let t = all[i];
            let idx = i - start;
            let left = i + 1 - plan.needed();
            let window = &all[left..=i];
            let as_of = precise(cutoffs[idx]);
            let master = self.store.parts(source, "master", Some(&as_of))?;
            let bars = self.store.parts(source, "bars", Some(&as_of))?;
            let retro = window
                .iter()
                .filter(|d| {
                    [&master, &bars]
                        .iter()
                        .any(|p| p.get(d).is_some_and(|p| p.fetched_at > as_of))
                })
                .count();
            later += usize::from(retro > 0);
            let events = &book.days[idx];
            later_events += usize::from(events.reconstructed);
            let same = |x: &Parts, y: &Parts| {
                window
                    .iter()
                    .all(|d| x.get(d).map(|p| p.import_id) == y.get(d).map(|p| p.import_id))
            };
            let latest = same(&master, &base.master) && same(&bars, &base.bars);
            versions += &format!("{as_of}:{retro}\n");
            let mut old;
            let mut other = Training::with_window(plan.window);
            let (market, index, training) = if latest {
                (&base.market, idx, &mut cache)
            } else {
                for d in window {
                    versions += &stockrank_store::day_version(master.get(d), bars.get(d));
                }
                old = self.load(source, cfg, window, master, bars)?;
                book.annotate(&mut old.market, left - start);
                (&old.market, plan.needed() - 1, &mut other)
            };
            let input = TestDay {
                market,
                index,
                actual: &base.market,
                actual_index: idx,
                calendar: &cal,
                events,
            };
            let (mut day, order) = match self.test_day(input, &plan, &methods, training) {
                Ok(r) => r,
                Err(e) if e.kind == Kind::Cancelled => return Err(e),
                Err(e) => (
                    json!({"day":t,"status":"計算不能","code":e.code,"message":e.message}),
                    Vec::new(),
                ),
            };
            day["retro_days"] = json!(retro);
            day["cutoff"] = json!(as_of);
            day["period"] = json!(match plan.split {
                Some(s) if t <= s => "条件選択",
                Some(_) if t < plan.eval_from => "空白",
                Some(_) => "評価",
                None => "全期間",
            });
            rows.push(day);
            orders.push(order);
        }
        let mut params = plan.params();
        params["observed_until"] = json!(all[b + 4]);
        params["market_digest"] = json!(sha256(versions.as_bytes()));
        params["event_digest"] = json!(book.digest);
        let stats = |v: &[V]| period(v, |r| &r["metrics"]);
        let mut body = json!({"params":params,"summary":stats(&rows),
            "computed":rows.iter().filter(|r|r["status"]=="ok").count(),
            "later_version_days":later,"later_event_days":later_events,"events":end.summary(),
            "note":"後日取得した入力は当時の配信内容を完全には再現できません。指定履歴は登録分のみです。"});
        if let Some(n) = selection_end {
            body["selection_period"] = stats(&rows[..n]);
            body["evaluation_period"] = stats(&rows[eval_at..]);
        }
        if opt.compare {
            body["comparison"] = comparisons(&rows, &names);
            if selection_end.is_some() {
                body["evaluation_comparison"] = comparisons(&rows[eval_at..], &names);
            }
        }
        if let Some(portfolio) = &opt.portfolio {
            let run = |offset| {
                simulate(
                    &base.market,
                    a - start + offset,
                    &orders[offset..],
                    opt.top,
                    cfg.fee(),
                    portfolio,
                )
            };
            body["portfolio"] = run(0);
            if selection_end.is_some() {
                body["evaluation_portfolio"] = run(eval_at);
            }
        }
        body["days"] = V::Array(rows);
        self.progress.tick("save", None, None)?;
        self.finish_plan(id, &plan, body)
    }

    /// 実行済みなら当日の最初の確定時刻。未実行なら固定された定時。
    fn known_at(&self, t: NaiveDate, cfg: &Settings) -> Result<Stamp> {
        let at_run: Option<String> = self
            .store
            .db
            .query_row(
                "SELECT min(h.decided_at) FROM run_history h JOIN runs r ON r.run_id=h.new_run
             WHERE h.mode='live' AND h.day=? AND r.source=?",
                params![t.to_string(), cfg.source],
                |r| r.get(0),
            )
            .map_err(sql)?;
        at_run
            .as_deref()
            .map(parse_stamp)
            .unwrap_or_else(|| Ok(at(t, hm(18, cfg.minute))))
    }
}

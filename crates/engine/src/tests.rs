use crate::{
    outcome::{evaluate, metrics, Outcome, State},
    primary::forecast,
    *,
};
use chrono::{Duration, NaiveDate};
use serde_json::{json, Value as V};
use std::{
    cell::Cell,
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use stockrank_ai_contract::Context as Request;
use stockrank_domain::{
    Clock, Error, Kind, Prediction, Progress, Quiet, Result, Settings, TestClock,
};
use stockrank_market_data::{synthetic::Synthetic, DayPart, Market, MarketDataSource};

fn dir(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/test");
    fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(root)
        .unwrap()
        .keep()
}
fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}
const T: &str = "2026-12-11";
fn open_at(root: &Path, clock: &Arc<TestClock>) -> App {
    App::open(Paths::under(root), None, clock.clone(), Box::new(Quiet)).unwrap()
}
/// 2026-12-11を最終日とする317営業日分を取り込み、金曜18時31分に合わせた実運用環境。
struct Live {
    root: PathBuf,
    clock: Arc<TestClock>,
    app: App,
}
fn live(name: &str) -> Live {
    let root = dir(name);
    let clock = Arc::new(TestClock::new("2026-12-11T18:31:00+09:00"));
    let mut app = open_at(&root, &clock);
    let s = Synthetic::new(d(T), 317, 100);
    s.write(&root.join("in"), 0, 316).unwrap();
    app.change_settings(patch(json!({"fee_bp":0,"risk":0.0,"mcp":true})))
        .unwrap();
    app.import_dir(&root.join("in"), false).unwrap();
    Live { root, clock, app }
}
fn patch(v: V) -> SettingsPatch {
    serde_json::from_value(v).unwrap()
}
impl Live {
    fn daily(&self) -> V {
        self.app.daily(DailyOptions::default()).unwrap()
    }
    fn at(&self, s: &str) -> &Self {
        self.clock.set(&format!("2026-12-14T{s}+09:00"));
        self
    }
    fn cx(&self) -> Request {
        serde_json::from_value(self.app.compare(None).unwrap()["request"]["context"].clone())
            .unwrap()
    }
    fn submit(&self, slot: &str, f: impl Fn(usize) -> &'static str) -> Result<V> {
        let cx = self.cx();
        let r = review(&cx, f);
        let file = self.root.join(format!("{slot}-{}.md", cx.snapshot_id));
        fs::write(&file, format!("# x\n~~~json stockrank-review\n{r}\n~~~\n")).unwrap();
        let v = self.app.import_md(&file, slot, false, None)?;
        self.app.import_md(&file, slot, true, v["digest"].as_str())
    }
    fn choice(&self, op: &str, f: impl Fn(usize) -> &'static str) -> Choice {
        choice(&self.app, op, f)
    }
    fn fixed(&self) -> V {
        let mut q = self.app.store.db.prepare("SELECT state,run_id,selection_id,compare_snapshot,receipts,ordering FROM evaluation_sets WHERE day=?").unwrap();
        q.query_row([T], |r| {
            Ok(json!({"state":r.get::<_,String>(0)?,"run":r.get::<_,Option<String>>(1)?,"selection":r.get::<_,Option<i64>>(2)?,
                "snapshot":r.get::<_,Option<String>>(3)?,"receipts":r.get::<_,String>(4)?,"ordering":r.get::<_,String>(5)?}))
        })
        .unwrap()
    }
}
/// 銘柄番号ごとの判断からReviewを作る。
fn review(cx: &Request, f: impl Fn(usize) -> &'static str) -> V {
    let rows: Vec<_> = cx
        .candidates
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let k = f(i);
            let src = json!([{"title":"試験","url":"https://www.jpx.co.jp/x","published_at":cx.news_cutoff}]);
            let src = if matches!(k, "adjust" | "exclude") { src } else { json!([]) };
            json!({"code":c.code,"decision":k,"target_delta_bp":if k=="adjust"{100}else{0},"trade_delta_bp":if k=="adjust"{-1}else{0},"reason":"試験","sources":src})
        })
        .collect();
    json!({"schema_version":"1.1","run_id":cx.run_id,"snapshot_id":cx.snapshot_id,"model_label":"m","market_summary":"試験","reviews":rows})
}
fn choice(app: &App, op: &str, f: impl Fn(usize) -> &'static str) -> Choice {
    let v = app.compare(None).unwrap();
    let codes: Vec<String> = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["code"].as_str().unwrap().into())
        .collect();
    let mut c = Choice {
        op_id: op.into(),
        run_id: v["run_id"].as_str().unwrap().into(),
        snapshot_id: v["request"]["snapshot_id"].as_str().map(String::from),
        seq: v["seq"].as_i64().unwrap(),
        parent: v["parent"].as_i64().unwrap(),
        choices: codes
            .iter()
            .enumerate()
            .map(|(i, c)| (c.clone(), f(i).to_string()))
            .collect(),
        verified: codes.into_iter().collect(),
        rounding_ack: true,
        digest: String::new(),
    };
    c.digest = app.try_selection(&c).unwrap()["digest"]
        .as_str()
        .unwrap()
        .into();
    c
}
fn code<X: std::fmt::Debug>(r: Result<X>) -> &'static str {
    r.unwrap_err().code
}

// ---- デモ（17章） ----
fn demo(name: &str) -> (App, PathBuf) {
    let root = dir(name);
    let clock: Arc<dyn Clock> = Arc::new(TestClock::new("2026-12-28T12:00:00+09:00"));
    let app = App::open(
        Paths::under(&root),
        Some(root.join("demo")),
        clock,
        Box::new(Quiet),
    )
    .unwrap();
    app.setup_demo().unwrap();
    (app, root)
}
fn ranks(app: &App, kind: &str) -> Vec<(String, String)> {
    app.view(None, kind, None).unwrap()["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| !r["rank"].is_null())
        .map(|r| {
            (
                r["code"].as_str().unwrap().into(),
                format!("{:+.2}", r["score"].as_f64().unwrap()),
            )
        })
        .collect()
}
#[test]
fn t15_t18_t28_t43_demo_round_trip() {
    let (app, root) = demo("demo");
    let pairs = |v: &[(&str, &str)]| {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect::<Vec<_>>()
    };
    let base = pairs(&[("111A0", "+0.43"), ("222B0", "+0.23"), ("333C0", "+0.14")]);
    assert_eq!(ranks(&app, "final"), base);
    let first = &app.view(None, "base", None).unwrap()["rows"][0];
    assert_eq!(first["outcome"]["trade_state"], "評価待ち");
    let md = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stockrank-if/examples/review.md");
    let v = app.import_md(&md, "codex", false, None).unwrap();
    assert_eq!(v["preview"]["rows"][0]["target_yen"], 2050.3);
    assert_eq!(app.compare(None).unwrap()["slots"]["codex"], "未提出");
    assert_eq!(
        code(app.import_md(&md, "codex", true, Some("x"))),
        "CHANGED"
    );
    app.import_md(&md, "codex", true, v["digest"].as_str())
        .unwrap();
    assert_eq!(
        app.compare(None).unwrap()["slots"],
        json!({"codex":"承認待ち","claude":"未提出"})
    );
    assert_eq!(ranks(&app, "final"), base);

    let mut c = choice(&app, "op1", |i| ["codex", "codex", "base"][i]);
    c.verified.clear();
    assert_eq!(code(app.confirm(&c)), "UNVERIFIED_SOURCE");
    let c = choice(&app, "op1", |i| ["codex", "codex", "base"][i]);
    let id = app.confirm(&c).unwrap()["selection_id"].clone();
    assert_eq!(app.confirm(&c).unwrap()["selection_id"], id);
    assert_eq!(
        ranks(&app, "final"),
        pairs(&[("111A0", "+0.23"), ("333C0", "+0.14")])
    );
    let row = &app.view(None, "final", None).unwrap()["rows"][0];
    assert!((row["target"].as_f64().unwrap() - 2050.3).abs() < 1e-9);

    app.demo_outcomes().unwrap();
    let e = app
        .ai_evaluation(&EvalFilter {
            top: 3,
            ..Default::default()
        })
        .unwrap();
    let near = |v: &V, x: f64| assert!((v.as_f64().unwrap() - x).abs() < 1e-12, "{v} {x}");
    near(&e["table"]["base"]["mean"], -0.002);
    near(&e["table"]["base"]["win_rate"], 1. / 3.);
    near(&e["table"]["final"]["mean"], 0.008);
    near(&e["table"]["final"]["win_rate"], 0.5);
    near(&e["table"]["final"]["vs_base"], 0.01);
    near(&e["excluded"][0]["outcome"]["trade"], -0.022);
    assert_eq!(e["absent_days"]["claude"], 1);
    assert_eq!(e["adjust_effect"]["codex"]["count"], 1);
    // 一次へ戻すとA、B、Cに戻り、どちらの版も履歴から参照できる。
    let mut r = choice(&app, "op2", |_| "base");
    r.verified.clear();
    app.confirm(&r).unwrap();
    assert_eq!(ranks(&app, "final"), base);
    let old = app.view(None, "final", id.as_i64()).unwrap();
    assert_eq!(old["count"], 2);
    assert!(!root.join("main.sqlite3").exists() && !root.join("exchange").exists());
}
#[test]
fn t43_missing_entry_is_not_replaced_by_a_lower_rank() {
    let (app, _) = demo("t43");
    app.demo_outcomes().unwrap();
    let run = app.active().unwrap().unwrap();
    let rows = app.predictions(&run.run_id).unwrap();
    let mut out = app.outcomes(&run.run_id).unwrap().1;
    out.insert("222B0".into(), Outcome::waiting(State::NoEntry));
    let all: Vec<_> = rows.iter().map(|r| r.code.clone()).collect();
    let m = metrics(&rows, &out, &all, 2);
    assert_eq!(
        (m["count"].clone(), m["evaluated"].clone()),
        (json!(2), json!(1))
    );
    assert!((m["mean"].as_f64().unwrap() - 0.018).abs() < 1e-12);
    assert_eq!(m["states"], json!({"評価済み":1,"買付不成立":1}));
}

// ---- 学習と検証 ----
fn market(s: &Synthetic, from: usize, to: usize) -> Market {
    let days = &s.days[from..=to];
    let mut by: BTreeMap<(NaiveDate, &str), &DayPart> = BTreeMap::new();
    for p in &s.parts {
        by.insert((p.day, p.kind), p);
    }
    Market::build(days, &Settings::default(), &HashSet::new(), &Quiet, |day| {
        let inst = |v: &Vec<String>| stockrank_market_data::Instrument {
            name: v[0].clone(),
            market: v[1].clone(),
            sector_code: v[2].clone(),
            product: v[3].clone(),
            sector_name: String::new(),
        };
        let get = |k| by.get(&(day, k)).map(|p| &p.rows);
        Ok(stockrank_market_data::DayData {
            version: "v".into(),
            master: get("master").map(|r| r.iter().map(|(c, v)| (c.clone(), inst(v))).collect()),
            bars: get("bars").map(|r| {
                r.iter()
                    .map(|(c, v)| (c.clone(), stockrank_domain::Bar::parse(v)))
                    .collect()
            }),
        })
    })
    .unwrap()
}
#[test]
fn t07_t42_future_values_never_change_a_past_forecast() {
    let mut s = Synthetic::new(d(T), 330, 100);
    let cfg = Settings::default();
    let a = forecast(&market(&s, 0, 329), 316, &cfg, &Quiet).unwrap();
    assert_eq!((a.models[0].rows, a.models[1].rows), (25_200, 25_200));
    assert_eq!((a.models[0].days, a.models[1].days), (252, 252));
    assert_eq!(
        forecast(&market(&s, 0, 315), 315, &cfg, &Quiet)
            .err()
            .unwrap()
            .code,
        "HISTORY"
    );
    let code = stockrank_market_data::synthetic::code(3);
    for i in 317..330 {
        *s.bar_mut(i, &code).unwrap() = ["9000", "9001", "8999", "9000", "5", "45000", "0.5"]
            .map(String::from)
            .to_vec();
    }
    let b = forecast(&market(&s, 0, 329), 316, &cfg, &Quiet).unwrap();
    assert_eq!((a.rows.clone(), a.models.clone()), (b.rows, b.models));
    // 寄与と切片の合計が予測に一致する。
    let r = &a.rows[0];
    let sum = r.intercepts.unwrap()[1] + r.contributions.unwrap()[1].iter().sum::<f64>();
    assert!((sum - r.trade).abs() < 1e-14);
}
#[test]
fn t09_no_candidates_is_a_success() {
    let s = Synthetic::new(d(T), 317, 100);
    let cfg = Settings {
        fee_bp: 500,
        risk: 2.,
        ..Default::default()
    };
    let f = forecast(&market(&s, 0, 316), 316, &cfg, &Quiet).unwrap();
    assert!(f.rows.len() == 100 && f.rows.iter().all(|r| r.rank.is_none()));
}
#[test]
fn t42_t47_backtest_counts() {
    let root = dir("t47");
    let clock = Arc::new(TestClock::new("2026-12-28T12:00:00+09:00"));
    let app = open_at(&root, &clock);
    let s = Synthetic::new(d(T), 400, 100);
    s.write(&root.join("a"), 0, 320).unwrap();
    app.import_dir(&root.join("a"), false).unwrap();
    assert!(app.backtest_range().unwrap().is_none());
    s.write(&root.join("b"), 321, 321).unwrap();
    app.import_dir(&root.join("b"), false).unwrap();
    assert_eq!(
        app.backtest_range().unwrap(),
        Some((s.days[316], s.days[316]))
    );
    s.write(&root.join("c"), 322, 399).unwrap();
    app.import_dir(&root.join("c"), false).unwrap();
    assert_eq!(
        app.backtest_range().unwrap(),
        Some((s.days[316], s.days[394]))
    );
    let opt = BacktestOptions {
        from: s.days[316].to_string(),
        to: s.days[394].to_string(),
        top: 10,
        select_until: Some(s.days[350].to_string()),
        ..Default::default()
    };
    let r = app.backtest(&opt).unwrap();
    assert_eq!(r["computed"], 79);
    assert_eq!(r["days"][0]["training_rows"], json!([25_200, 25_200]));
    assert_eq!(r["days"][78]["training_rows"], json!([25_200, 25_200]));
    assert_eq!(r["selection_period"]["days"], 35);
    assert_eq!(r["evaluation_period"]["days"], 39);
    assert_eq!(r["exploratory"], false);
    assert_eq!(
        app.backtest(&BacktestOptions {
            fee_bp: Some(50),
            ..opt.clone()
        })
        .unwrap()["exploratory"],
        true
    );
    assert_eq!(
        code(app.backtest(&BacktestOptions {
            from: s.days[315].to_string(),
            ..opt
        })),
        "RANGE"
    );
    assert!(app.active().unwrap().is_none() && !root.join("exchange/context.json").exists());
}
#[test]
fn t41_outcome_states() {
    let mut s = Synthetic::new(d(T), 6, 4);
    let c: Vec<_> = (0..4).map(stockrank_market_data::synthetic::code).collect();
    let row = |v: &str| v.split(',').map(String::from).collect::<Vec<_>>();
    for i in 0..6 {
        *s.bar_mut(i, &c[0]).unwrap() = row(if i == 0 {
            "2000,2000,2000,2000,1,1,1"
        } else {
            "1000,1020,1000,1020,1,1,1"
        });
    }
    s.bar_mut(1, &c[0]).unwrap()[6] = "0.5".into();
    *s.bar_mut(1, &c[1]).unwrap() = row(",,,,,,1");
    *s.bar_mut(5, &c[2]).unwrap() = row(",,,,,,1");
    let day = s.days[4];
    let gone = |p: &&mut DayPart| p.kind != "calendar" && p.day >= day;
    for p in s.parts.iter_mut().filter(gone) {
        p.rows.remove(&c[3]);
    }
    let rows: Vec<_> = c
        .iter()
        .map(|c| Prediction {
            code: c.clone(),
            ..Default::default()
        })
        .collect();
    let m = market(&s, 0, 5);
    // 4銘柄では1件の欠落でも網羅率を割るため、照合規則だけを見る。
    let mut m = m;
    m.quality.iter_mut().for_each(|q| q.error = None);
    let days: [NaiveDate; 6] = s.days.clone().try_into().unwrap();
    let out = evaluate(&rows, &m, 0, &days, days[5], 0.002);
    let a = out[&c[0]];
    assert!((a.trade.unwrap() - 0.018).abs() < 1e-12 && (a.price.unwrap() - 2040.).abs() < 1e-9);
    assert_eq!(
        (out[&c[1]].trade_state, out[&c[1]].price_state),
        (State::NoEntry, State::Done)
    );
    assert_eq!(
        (out[&c[2]].trade_state, out[&c[2]].price_state),
        (State::Unavailable, State::Unavailable)
    );
    assert_eq!(out[&c[3]].trade_state, State::Unavailable);
    assert_eq!(
        evaluate(&rows, &m, 0, &days, days[0], 0.)[&c[0]].trade_state,
        State::Waiting
    );
    m.quality[5].error = Some("未着".into());
    assert_eq!(
        evaluate(&rows, &m, 0, &days, days[5], 0.)[&c[0]].trade_state,
        State::Data
    );
}

// ---- 日次処理 ----
#[test]
fn t10_t12_reruns_and_setting_changes() {
    let mut l = live("t10");
    let a = l.daily();
    assert_eq!(
        (a["status"].clone(), a["day"].clone()),
        (json!("ok"), json!(T))
    );
    assert_eq!(l.daily()["status"], "unchanged");
    let first = l.app.active().unwrap().unwrap();
    l.app
        .change_settings(patch(json!({"budget":300000,"top":20})))
        .unwrap();
    assert_eq!(l.daily()["status"], "unchanged");
    l.app.change_settings(patch(json!({"fee_bp":30}))).unwrap();
    let b = l.daily();
    assert_ne!(a["run_id"], b["run_id"]);
    // 設定を戻すと同じ結果を再利用し、切替履歴だけが増える。
    l.app.change_settings(patch(json!({"fee_bp":0}))).unwrap();
    let c = l.daily();
    assert_eq!(
        (c["run_id"].clone(), c["status"].clone()),
        (a["run_id"].clone(), json!("ok"))
    );
    let again = l.app.active().unwrap().unwrap();
    assert!(again.seq > first.seq);
    assert_eq!(l.cx().snapshot_id, "r02");
    // 中止と同時起動では旧版を保つ。
    struct Stop(Cell<u32>);
    impl Progress for Stop {
        fn tick(&self, stage: &str, _: Option<u64>, _: Option<u64>) -> Result<()> {
            self.0.set(self.0.get() + 1);
            if stage == "save" {
                return Err(Error::new(Kind::Cancelled, "CANCELLED", "中止しました"));
            }
            Ok(())
        }
    }
    l.app.change_settings(patch(json!({"fee_bp":40}))).unwrap();
    l.app.progress = Box::new(Stop(Cell::new(0)));
    let e = l.app.daily(DailyOptions::default()).unwrap_err();
    assert_eq!(e.exit_code(), 7);
    assert_eq!(l.app.active().unwrap().unwrap().run_id, again.run_id);
    assert_eq!(
        l.app
            .daily(DailyOptions {
                retry: true,
                ..Default::default()
            })
            .unwrap()["status"],
        "unchanged"
    );
    let other = open_at(&l.root, &l.clock);
    let _held = other.job_lock().unwrap();
    assert_eq!(
        l.app
            .daily(DailyOptions::default())
            .unwrap_err()
            .exit_code(),
        6
    );
}
#[test]
fn t10_same_data_from_later_imports_keeps_the_run_id() {
    let l = live("t10b");
    let a = l.daily();
    let s = Synthetic::new(d(T), 317, 100);
    s.write(&l.root.join("again"), 300, 316).unwrap();
    assert_eq!(
        l.app.import_dir(&l.root.join("again"), false).unwrap()["changed"],
        false
    );
    assert_eq!(l.daily()["run_id"], a["run_id"]);
}
#[test]
fn t09_t42_history_must_be_317_days() {
    let root = dir("t09");
    let clock = Arc::new(TestClock::new("2026-12-11T18:31:00+09:00"));
    let app = open_at(&root, &clock);
    let s = Synthetic::new(d(T), 317, 100);
    s.write(&root.join("in"), 1, 316).unwrap();
    app.import_dir(&root.join("in"), false).unwrap();
    let e = app.daily(DailyOptions::default()).unwrap_err();
    assert_eq!((e.code, e.exit_code()), ("HISTORY", 4));
    s.write(&root.join("in0"), 0, 0).unwrap();
    app.import_dir(&root.join("in0"), false).unwrap();
    assert_eq!(app.daily(DailyOptions::default()).unwrap()["status"], "ok");
}
#[test]
fn t03_t46_missing_day_is_retried_and_the_old_version_stays() {
    let mut l = live("t46");
    let a = l.daily();
    let day = d("2026-12-14");
    l.clock.set("2026-12-14T18:30:00+09:00");
    let e = l
        .app
        .daily(DailyOptions {
            scheduled: true,
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!((e.code, e.exit_code()), ("NOT_READY", 3));
    let st = l.app.status().unwrap();
    assert_eq!(st["run_id"], a["run_id"]);
    assert!(st["warnings"][0].as_str().unwrap().contains("更新未完了"));
    // 20時の再確認までに届いた組をREADYで取り込む。
    let drop = l.root.join("drop");
    let s = Synthetic::new(day, 318, 100);
    s.write(&drop.join("1214"), 317, 317).unwrap();
    l.app
        .change_settings(patch(json!({"import_dir":drop})))
        .unwrap();
    l.clock.set("2026-12-14T19:00:00+09:00");
    let retry = || {
        l.app.daily(DailyOptions {
            retry: true,
            ..Default::default()
        })
    };
    assert_eq!(code(retry()), "NOT_READY");
    fs::write(drop.join("1214/READY"), "").unwrap();
    l.clock.set("2026-12-14T20:00:00+09:00");
    let r = retry().unwrap();
    assert_eq!(
        (r["status"].clone(), r["day"].clone()),
        (json!("ok"), json!("2026-12-14"))
    );
    l.clock.set("2026-12-14T21:00:00+09:00");
    assert_eq!(retry().unwrap()["status"], "unchanged");
}
#[test]
fn t10_t46_killed_job_is_detected_and_retried_but_a_running_one_is_kept() {
    let l = live("t10-killed");
    let start = || {
        l.app
            .store
            .db
            .execute(
                "INSERT INTO jobs(kind,day,started_at,status) VALUES('daily',?,?,'running')",
                [T, "2026-12-11T18:30:00+09:00"],
            )
            .unwrap()
    };
    assert_eq!(
        l.app.status().unwrap()["warnings"][0],
        "未実行: 2026-12-11分の更新がまだです"
    );
    start();
    let other = open_at(&l.root, &l.clock);
    let lock = other.job_lock().unwrap();
    start();
    let e = l.app.daily(DailyOptions::default()).unwrap_err();
    assert_eq!((e.code, e.exit_code()), ("BUSY", 6));
    assert_eq!(l.app.status().unwrap()["last_attempt"]["status"], "running");
    drop(lock);
    l.app.recover().unwrap();
    assert_eq!(
        l.app.status().unwrap()["last_attempt"]["status"],
        "interrupted"
    );
    let r = l
        .app
        .daily(DailyOptions {
            retry: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r["status"], "ok");
    assert_eq!(l.app.status().unwrap()["warnings"], json!([]));
}
#[test]
fn t02_weekend_runs_do_not_make_a_new_day() {
    let l = live("t02");
    l.daily();
    l.clock.set("2026-12-13T18:30:00+09:00");
    let r = l
        .app
        .daily(DailyOptions {
            scheduled: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        (r["status"].clone(), r["day"].clone()),
        (json!("unchanged"), json!(T))
    );
}
#[test]
fn unknown_open_time_holds_the_run_until_registered() {
    let l = live("half");
    let cal = DayPart {
        kind: "calendar",
        day: d("2026-12-14"),
        rows: [(String::new(), vec!["2".into()])].into(),
    };
    l.app
        .store
        .insert_parts("csv", "t", "t", l.app.now(), &[cal])
        .unwrap();
    assert_eq!(code(l.app.daily(DailyOptions::default())), "SESSION");
    l.app.set_session("2026-12-14", "09:00", "11:30").unwrap();
    assert_eq!(l.daily()["status"], "ok");
}

// ---- 締切と承認 ----
#[test]
fn t23_t24_t37_confirmation_window_and_reissue() {
    let l = live("t37");
    l.daily();
    l.at("08:10:00")
        .submit("codex", |i| if i == 0 { "exclude" } else { "unchanged" })
        .unwrap();
    let c = l.choice("a", |i| if i == 0 { "codex" } else { "base" });
    assert_eq!(code(l.at("07:59:59.999").app.confirm(&c)), "WINDOW_CLOSED");
    let id = l.at("08:20:00").app.confirm(&c).unwrap()["selection_id"].clone();
    // 再発行しても確定済みの採用版は残り、選択欄は一次から始まる。
    l.app.publish(None, true).unwrap();
    let v = l.app.compare(None).unwrap();
    assert_eq!(v["request"]["snapshot_id"], "r02");
    assert_eq!(v["slots"]["codex"], "未提出");
    assert!(v["choices"]
        .as_object()
        .unwrap()
        .values()
        .all(|x| x == "base"));
    assert_eq!(v["confirmed"]["snapshot_id"], "r01");
    let r02 = l.choice("b", |_| "base");
    assert_eq!(code(l.at("09:00:00").app.confirm(&r02)), "WINDOW_CLOSED");
    let r = l.app.close_due().unwrap();
    assert_eq!(r.len(), 1);
    let f = l.fixed();
    assert_eq!(
        (f["selection"].clone(), f["snapshot"].clone()),
        (id, json!("r01"))
    );
    assert!(f["receipts"].as_str().unwrap().contains("r01.codex"));
    // 時計が戻っても、再起動しても変わらない。
    l.at("08:30:00");
    assert!(open_at(&l.root, &l.clock).close_due().unwrap().is_empty());
    assert_eq!(l.fixed(), f);
    assert_eq!(
        code(l.at("09:01:00").app.publish(None, true)),
        "WINDOW_CLOSED"
    );
}
#[test]
fn t37_a_new_primary_version_drops_old_proposals() {
    let mut l = live("t37b");
    l.daily();
    l.at("08:10:00")
        .submit("codex", |i| if i == 0 { "exclude" } else { "unchanged" })
        .unwrap();
    let c = l.choice("a", |i| if i == 0 { "codex" } else { "base" });
    l.app.confirm(&c).unwrap();
    l.app.change_settings(patch(json!({"fee_bp":1}))).unwrap();
    let b = l.daily();
    let stale = Choice {
        op_id: "z".into(),
        ..c
    };
    assert_eq!(code(l.app.confirm(&stale)), "STALE_CONTEXT");
    // 最初の一次版へ戻しても、以前の承認は復活しない。
    l.app.change_settings(patch(json!({"fee_bp":0}))).unwrap();
    let back = l.daily();
    assert_ne!(back["run_id"], b["run_id"]);
    assert_eq!(
        l.app.view(None, "final", None).unwrap()["final_kind"],
        "base"
    );
    l.at("09:00:00").app.close_due().unwrap();
    let f = l.fixed();
    assert_eq!(
        (
            f["run"].clone(),
            f["selection"].clone(),
            f["snapshot"].clone()
        ),
        (back["run_id"].clone(), V::Null, json!("r02"))
    );
    assert_eq!(f["receipts"], "[]");
}
#[test]
fn t36_late_collection_and_late_primary() {
    let l = live("t36");
    l.daily();
    l.at("08:59:59");
    let cx = l.cx();
    let raw = review(&cx, |i| if i == 0 { "exclude" } else { "unchanged" });
    let r = stockrank_ai_contract::check_review(&cx, &raw).unwrap();
    let x = &l.app.exchange;
    x.submit(
        &x.lock().unwrap(),
        &cx,
        "claude",
        "mcp",
        &r,
        l.clock.as_ref(),
        || Ok(()),
    )
    .unwrap();
    l.at("09:00:01").app.recover().unwrap();
    let v = l.app.compare(None).unwrap();
    assert_eq!(v["proposals"]["claude"]["state"], "late");
    let f = l.fixed();
    assert_eq!(
        (f["selection"].clone(), f["receipts"].clone()),
        (V::Null, json!("[]"))
    );
    // 締切後は参考計算だけができる。
    let c = l.choice("a", |i| if i == 0 { "claude" } else { "base" });
    assert_eq!(code(l.app.confirm(&c)), "WINDOW_CLOSED");

    let l = live("t36b");
    l.at("09:30:00");
    assert_eq!(l.daily()["status"], "late");
    assert!(l.app.active().unwrap().is_none());
    assert!(!l.root.join("exchange/context.json").exists());
}
#[test]
fn t36_no_run_before_the_deadline_is_recorded_as_none() {
    let l = live("t36c");
    l.daily();
    let s = Synthetic::new(d("2026-12-14"), 318, 100);
    s.write(&l.root.join("n"), 317, 317).unwrap();
    l.clock.set("2026-12-15T09:10:00+09:00");
    l.app.import_dir(&l.root.join("n"), false).unwrap();
    assert_eq!(l.daily()["status"], "late");
    let mut q = l
        .app
        .store
        .db
        .prepare("SELECT day,state FROM evaluation_sets ORDER BY day")
        .unwrap();
    let v: Vec<(String, String)> = q
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(
        v,
        [
            (T.into(), "fixed".into()),
            ("2026-12-14".into(), "none".into())
        ]
    );
}
#[test]
fn t25_exclude_all_leaves_zero_and_never_refills() {
    let l = live("t25");
    let n = l.daily()["candidates"].as_u64().unwrap();
    assert!(n > 30, "候補{n}件");
    l.at("08:10:00").submit("codex", |_| "exclude").unwrap();
    let c = l.choice("a", |_| "codex");
    assert_eq!(l.app.confirm(&c).unwrap()["remaining"], 0);
    let v = l.app.view(None, "final", None).unwrap();
    assert_eq!(
        (v["count"].clone(), v["label"].clone()),
        (json!(0), json!("AI見直し版（対象30件）"))
    );
    assert_eq!(l.app.view(None, "base", None).unwrap()["count"], n);
    l.at("09:00:00").app.close_due().unwrap();
    assert_eq!(l.fixed()["ordering"], "[]");
}
#[test]
fn t25_zero_primary_candidates_withdraw_the_request() {
    let mut l = live("t25b");
    l.daily();
    assert!(l.root.join("exchange/context.json").exists());
    l.app
        .change_settings(patch(json!({"fee_bp":500,"risk":2.0})))
        .unwrap();
    assert_eq!(l.daily()["candidates"], 0);
    assert!(!l.root.join("exchange/context.json").exists());
    assert!(l.app.compare(None).unwrap()["request"].is_null());
}
#[test]
fn t24_conflicting_proposals_warn_and_only_one_applies() {
    let l = live("t24");
    l.daily();
    l.at("08:10:00");
    l.submit("codex", |i| ["exclude", "adjust", "unverified"][i.min(2)])
        .unwrap();
    l.submit("claude", |i| {
        ["unchanged", "adjust", "unverified"][i.min(2)]
    })
    .unwrap();
    let c = l.choice("a", |i| if i == 1 { "claude" } else { "base" });
    let v = l.app.try_selection(&c).unwrap();
    let w: Vec<_> = v["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["warning"].as_str().unwrap())
        .collect();
    assert!(w[0].contains("見送り") && w.iter().any(|s| s.contains("両方とも未確認")));
    let second = &l.cx().candidates[1];
    let row = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["code"] == second.code.as_str())
        .unwrap();
    let base = l.app.view(None, "base", None).unwrap()["rows"][1]["trade"]
        .as_f64()
        .unwrap();
    assert!((row["trade"].as_f64().unwrap() - (base - 0.0001)).abs() < 1e-15);
}
#[test]
fn t26_tampered_receipt_cannot_be_used() {
    let l = live("t26");
    l.daily();
    l.at("08:10:00").submit("codex", |_| "unchanged").unwrap();
    let c = l.choice("a", |i| if i == 0 { "codex" } else { "base" });
    let p = l.app.exchange.receipt_path(&l.cx().receipt_id("codex"));
    let s = fs::read_to_string(&p).unwrap().replace("試験", "改変");
    fs::write(&p, s).unwrap();
    assert_eq!(code(l.app.confirm(&c)), "BAD_RECEIPT");
    assert_eq!(
        l.app.compare(None).unwrap()["proposals"]["codex"]["state"],
        "quarantined"
    );
    assert_eq!(
        l.app.view(None, "final", None).unwrap()["final_kind"],
        "base"
    );
    // 取消後の依頼では確定できない。
    let l = live("t26b");
    l.daily();
    l.at("08:10:00").submit("codex", |_| "unchanged").unwrap();
    let c = l.choice("a", |i| if i == 0 { "codex" } else { "base" });
    l.app.cancel_request().unwrap();
    assert!(!l.root.join("exchange/context.json").exists());
    assert_eq!(code(l.app.confirm(&c)), "STALE_CONTEXT");
}
#[test]
fn t27_t38_markdown_works_without_mcp_and_shares_receipts() {
    let mut l = live("t38");
    l.app.change_settings(patch(json!({"mcp":false}))).unwrap();
    l.daily();
    let out = l.root.join("ai.md");
    l.app.export_md(&out, false).unwrap();
    assert_eq!(code(l.app.export_md(&out, false)), "EXISTS");
    assert!(!l.root.join("exchange/context.json").exists());
    let r = l.at("08:10:00").submit("codex", |_| "unchanged").unwrap();
    // 同じ枠へMCP経由で行順だけが異なる提案を送っても、最初の受付を保つ。
    let cx = l.cx();
    let mut v = review(&cx, |_| "unchanged");
    v["reviews"].as_array_mut().unwrap().reverse();
    let x = &l.app.exchange;
    let send = |v: &V| {
        let r = stockrank_ai_contract::check_review(&cx, v).unwrap();
        x.submit(
            &x.lock().unwrap(),
            &cx,
            "codex",
            "mcp",
            &r,
            l.clock.as_ref(),
            || Ok(()),
        )
    };
    assert_eq!(json!(send(&v).unwrap()), r);
    v["reviews"][0]["reason"] = json!("変更");
    assert_eq!(code(send(&v)), "CONFLICT");
    l.app.collect().unwrap();
    let p = &l.app.compare(None).unwrap()["proposals"]["codex"];
    assert_eq!(
        (p["channel"].clone(), p["state"].clone()),
        (json!("markdown"), json!("ok"))
    );
    assert_eq!(
        x.context(&x.lock().unwrap()).unwrap_err().code,
        "DATA_UNAVAILABLE"
    );
    // MCPを有効にすると同じ依頼が公開され、Markdownの内容と一致する。
    l.app.change_settings(patch(json!({"mcp":true}))).unwrap();
    let x = &l.app.exchange;
    assert_eq!(x.context(&x.lock().unwrap()).unwrap(), cx);
    let md = fs::read_to_string(out).unwrap();
    assert!(md.contains(&format!("\"run_id\": \"{}\"", cx.run_id)));
}
#[test]
fn t39_parent_version_operation_id_and_deadline() {
    let l = live("t39");
    l.daily();
    l.at("08:10:00")
        .submit("codex", |i| if i < 2 { "exclude" } else { "unchanged" })
        .unwrap();
    let a = l.choice("a", |i| if i == 0 { "codex" } else { "base" });
    let b = l.choice("b", |i| if i == 1 { "codex" } else { "base" });
    let first = l.app.confirm(&a).unwrap();
    assert_eq!(code(l.app.confirm(&b)), "STALE_PARENT");
    assert_eq!(
        l.app.confirm(&a).unwrap()["selection_id"],
        first["selection_id"]
    );
    let changed = Choice {
        choices: b.choices.clone(),
        ..a
    };
    assert_eq!(code(l.app.confirm(&changed)), "CONFLICT");
    // 操作時は締切前でも、保存直前が9時なら確定しない。
    let c = l.choice("c", |_| "base");
    l.clock
        .sequence(&["2026-12-14T08:59:59.999+09:00", "2026-12-14T09:00:00+09:00"]);
    assert_eq!(code(l.app.confirm(&c)), "WINDOW_CLOSED");
    let n: i64 = l
        .app
        .store
        .db
        .query_row("SELECT count(*) FROM selection_versions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
}
#[test]
fn t11_t32_corrections_after_the_deadline_only_add_outcomes() {
    let l = live("t11");
    l.daily();
    l.at("09:00:00").app.close_due().unwrap();
    let f = l.fixed();
    let s = Synthetic::new(d("2026-12-18"), 322, 100);
    // 架空データは起点が違うため、12/14以降だけを追加する。
    s.write(&l.root.join("w"), 317, 321).unwrap();
    l.clock.set("2026-12-18T17:00:00+09:00");
    l.app.import_dir(&l.root.join("w"), false).unwrap();
    assert_eq!(l.app.reconcile().unwrap(), 1);
    assert_eq!(l.app.reconcile().unwrap(), 0);
    let h = l.app.history(None, None, 10).unwrap();
    assert_eq!(h["live"]["summary"]["evaluated"], 10);
    let run = l.app.active().unwrap().unwrap();
    let before = l.app.predictions(&run.run_id).unwrap();
    // 評価日の無約定への訂正は新しい評価版になり、分母から外れる。
    let mut s = s;
    let top = before[0].code.clone();
    *s.bar_mut(321, &top).unwrap() = ["", "", "", "", "", "", "1"].map(String::from).to_vec();
    s.write(&l.root.join("x"), 321, 321).unwrap();
    l.app.import_dir(&l.root.join("x"), false).unwrap();
    assert_eq!(l.app.reconcile().unwrap(), 1);
    let h = l.app.history(None, None, 10).unwrap();
    let day = &h["live"]["days"][0];
    assert_eq!(
        (day["evaluated"].clone(), day["states"]["評価不能"].clone()),
        (json!(9), json!(1))
    );
    assert_eq!(day["version"]["version"], 2);
    assert_eq!(l.fixed(), f);
    assert_eq!(l.app.predictions(&run.run_id).unwrap(), before);
}
#[test]
fn t44_rounding_difference_needs_acknowledgement() {
    // 12.3の例: B=20.4bp、費用20bp、λ=0。元の精度では候補、公開値では候補外になる。
    let mut l = live("t44");
    l.app.change_settings(patch(json!({"fee_bp":20}))).unwrap();
    let row = |code: &str, trade: f64| Prediction {
        code: code.into(),
        name: "架空".into(),
        sector: "機械".into(),
        close: 100.,
        target: 101.,
        trade,
        sigma: 0.01,
        source: "base".into(),
        ..Default::default()
    };
    let mut rows = vec![row("111A0", 0.01), row("222B0", 0.00204)];
    stockrank_domain::rank(&mut rows, &l.app.settings);
    assert_eq!(rows[1].rank, Some(2));
    let s = Synthetic::new(d(T), 317, 100);
    let models = forecast(&market(&s, 0, 316), 316, &l.app.settings, &Quiet)
        .unwrap()
        .models;
    let window = l.app.store.calendar("csv").unwrap().window(d(T)).unwrap();
    l.app
        .activate(&crate::daily::Draft {
            run_id: "round".into(),
            day: d(T),
            source: "csv",
            settings: &l.app.settings,
            window: &window,
            snapshot: None,
            forecast: &crate::primary::Forecast {
                rows,
                models,
                exclusions: BTreeMap::new(),
            },
            quality: V::Null,
            models: true,
        })
        .unwrap();
    l.at("08:10:00").submit("codex", |_| "unchanged").unwrap();
    let mut c = l.choice("a", |i| if i == 1 { "codex" } else { "base" });
    let v = l.app.try_selection(&c).unwrap();
    assert_eq!(v["remaining"], 2);
    assert_eq!(
        v["rounding"],
        json!([{"code":"222B0","rank":2,"public_rank":null}])
    );
    let public = &l.app.compare(None).unwrap()["rows"][1]["codex"]["preview"];
    assert_eq!(
        (public["net_bp"].clone(), public["eligible"].clone()),
        (json!(0), json!(false))
    );
    c.rounding_ack = false;
    assert_eq!(code(l.app.confirm(&c)), "ROUNDING");
    c.rounding_ack = true;
    assert_eq!(l.app.confirm(&c).unwrap()["remaining"], 2);
}
#[test]
fn t13_t30_restore_keeps_the_current_copy_and_holds_unknown_days() {
    let l = live("t30");
    l.daily();
    let b = l.app.backup().unwrap();
    l.at("08:10:00")
        .submit("codex", |i| if i == 0 { "exclude" } else { "unchanged" })
        .unwrap();
    l.app
        .confirm(&l.choice("a", |i| if i == 0 { "codex" } else { "base" }))
        .unwrap();
    l.at("10:00:00");
    let Live { root, clock, app } = l;
    let r = app
        .restore(Path::new(b["backup"].as_str().unwrap()))
        .unwrap();
    assert_eq!(r["held_days"], 1);
    assert!(Path::new(r["previous"].as_str().unwrap()).exists());
    let app = open_at(&root, &clock);
    assert_eq!(app.view(None, "final", None).unwrap()["final_kind"], "none");
    // 復元元にない提案は、締切後の回収として参考専用になる。
    app.collect().unwrap();
    assert_eq!(
        app.compare(None).unwrap()["proposals"]["codex"]["state"],
        "late"
    );
    let bad = root.join("bad.sqlite3");
    fs::write(&bad, "not a database").unwrap();
    assert_eq!(code(app.restore(&bad)), "BACKUP");
}
#[test]
fn t13_api_key_permissions_and_disk_space() {
    use std::os::unix::fs::PermissionsExt;
    let root = dir("t13");
    let app = open_at(
        &root,
        &Arc::new(TestClock::new("2026-12-11T18:31:00+09:00")),
    );
    assert_eq!(code(app.api_key()), "AUTH");
    app.save_api_key("abc-123\n").unwrap();
    assert_eq!(app.api_key().unwrap(), "abc-123");
    let p = root.join("config/jquants_api_key");
    assert_eq!(
        fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(code(app.api_key()), "AUTH");
    assert_eq!(crate::app::enough(100, 0).unwrap_err().exit_code(), 5);
}

// ---- API経由 ----
struct Fake {
    s: Synthetic,
    fail_on: Option<NaiveDate>,
    asked: Vec<NaiveDate>,
}
impl MarketDataSource for Fake {
    fn calendar(&mut self, from: NaiveDate, to: NaiveDate) -> Result<Vec<DayPart>> {
        Ok(self
            .s
            .parts
            .iter()
            .filter(|p| p.kind == "calendar" && p.day >= from && p.day <= to)
            .cloned()
            .collect())
    }
    fn day(&mut self, day: NaiveDate, _: &dyn Progress) -> Result<Vec<DayPart>> {
        self.asked.push(day);
        if self.fail_on == Some(day) {
            return Err(Error::fetch("TRANSIENT", "x"));
        }
        Ok(self
            .s
            .parts
            .iter()
            .filter(|p| p.kind != "calendar" && p.day == day)
            .cloned()
            .collect())
    }
}
#[test]
fn t03_api_sync_resumes_from_the_failed_day() {
    let root = dir("api");
    let clock = Arc::new(TestClock::new("2026-12-11T18:31:00+09:00"));
    let mut app = open_at(&root, &clock);
    app.change_settings(patch(json!({"source":"jquants-light"})))
        .unwrap();
    let s = Synthetic::new(d(T), 380, 100);
    let stop = s.days[200];
    let mut api = Fake {
        s,
        fail_on: Some(stop),
        asked: vec![],
    };
    let opt = DailyOptions::default();
    assert_eq!(code(app.daily_from(Some(&mut api), &opt)), "TRANSIENT");
    assert!(app.active().unwrap().is_none());
    api.fail_on = None;
    api.asked.clear();
    assert_eq!(
        app.daily_from(Some(&mut api), &opt).unwrap().0["status"],
        "ok"
    );
    assert_eq!(api.asked[0], stop);
    api.asked.clear();
    assert_eq!(
        app.daily_from(Some(&mut api), &opt).unwrap().0["status"],
        "unchanged"
    );
    assert_eq!(api.asked.len(), 5);
    let mut app = app;
    app.change_settings(patch(json!({"source":"jquants-free"})))
        .unwrap();
    assert_eq!(code(app.daily(DailyOptions::default())), "FREE_PLAN");
    let (a, b) = crate::data::plan_range(d("2026-12-28"), true);
    assert_eq!(
        (a, b),
        (d("2024-10-05"), d("2026-12-28") - Duration::weeks(12))
    );
    assert_eq!(code(app.sync("2026-12-01", "2026-12-28")), "RANGE");
}
#[test]
fn price_db_ranks_without_csv_and_stops_when_it_is_behind() {
    use stockrank_market_data::pricedb::PriceDb;
    let root = dir("price-db");
    let clock = Arc::new(TestClock::new("2026-12-11T18:31:00+09:00"));
    let mut app = open_at(&root, &clock);
    app.change_settings(patch(json!({"source":"db"}))).unwrap();
    assert_eq!(code(app.daily(DailyOptions::default())), "PRICE_DB");
    assert_eq!(
        code(app.change_settings(patch(json!({"price_db":"a.db"})))),
        "SETTINGS"
    );
    // 祝日は人工データの休日に合わせる。年末年始は休みになるため、日数に余裕を持たせる。
    let s = Synthetic::new(d(T), 330, 100);
    let mut holidays: std::collections::BTreeSet<NaiveDate> = [d("2027-01-01")].into();
    let mut list = BTreeMap::new();
    let path = root.join("prices.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE stock_prices(ticker TEXT,date TEXT,raw_open REAL,raw_high REAL,raw_low REAL,raw_close REAL,raw_volume INTEGER,split REAL,PRIMARY KEY(ticker,date)); BEGIN").unwrap();
    for p in &s.parts {
        for (c, v) in &p.rows {
            match p.kind {
                "calendar" if v[0] == "0" => {
                    holidays.insert(p.day);
                }
                "master" => {
                    list.insert(c.clone(), <[String; 5]>::try_from(v.clone()).unwrap());
                }
                "bars" => {
                    let n: Vec<Option<f64>> = v.iter().map(|x| x.parse().ok()).collect();
                    let split = 1. / n[6].unwrap();
                    db.execute(
                        "INSERT INTO stock_prices VALUES(?,?,?,?,?,?,?,?)",
                        rusqlite::params![
                            &c[..4],
                            p.day.to_string(),
                            n[0],
                            n[1],
                            n[2],
                            n[3],
                            n[4].unwrap_or(0.),
                            split
                        ],
                    )
                    .unwrap();
                }
                _ => {}
            }
        }
    }
    db.execute_batch("COMMIT").unwrap();
    let open = || PriceDb::with(&path, list.clone(), holidays.clone()).unwrap();
    let opt = DailyOptions::default();
    let v = app.daily_from(Some(&mut open()), &opt).unwrap().0;
    assert_eq!((&v["status"], &v["day"]), (&json!("ok"), &json!(T)));
    let v = app.daily_from(Some(&mut open()), &opt).unwrap().0;
    assert_eq!(v["status"], "unchanged");
    // 同期はDBの最終日までで終える。
    let v = app
        .sync_db(&mut open(), "2026-12-01", "2026-12-20")
        .unwrap();
    assert_eq!(v["to"], T);
    clock.set("2026-12-14T18:31:00+09:00");
    assert_eq!(code(app.daily_from(Some(&mut open()), &opt)), "NOT_READY");
    assert!(app.active().unwrap().is_some());
}

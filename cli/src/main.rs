//! 画面と定時実行が共通で使う業務CLI。DBへ書き込む唯一の入口。
mod args;
mod system;

use args::Args;
use serde_json::{json, Value as V};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use stockrank_domain::{log, Context, Error, Kind, Progress, Quiet, Ranking, Result, SystemClock};
use stockrank_engine::{
    plan_range, App, BacktestOptions, Choice, DailyOptions, EvalFilter, Paths, PortfolioOptions,
    SettingsPatch,
};

const HELP: &str = "使い方: stockrank コマンド [オプション]

市場データ   import --dir DIR [--preview] / sync --from 日付 --to 日付
             import-events --input FILE [--preview] / sync-financials --from 日付 --to 日付 [--refresh]
             quality --from 日付 --to 日付
             confirm-drop --day 日付 --market 市場 --version 入力版 --reason 理由
予測と検証   daily [--dir DIR] [--scheduled] [--retry-pending]
             backtest --from 日付 --to 日付 [--top K] [--fee BP] [--select-until 日付] [--train-days 日数]
               [--ranking separate|legacy] [--min-volatility %] [--max-volatility %]
               [--financials on|off] [--compare] [--reconstruct-events] [--plan-only]
               [--capital 円 [--lot 株数] [--daily-bp BP] [--allow-duplicates]]
             backtest-run --id 計画番号
参照         status / view [--kind base|final] [--run-id ID] [--selection ID]
             detail --run-id ID --code コード / history [--from] [--to] [--top K] / backtest-result --id ID [--output FILE [--overwrite]]
AI連携       ai publish [--run-id ID] [--reissue] / ai cancel / ai collect / ai close-due
             ai export-md --output FILE [--overwrite]
             ai import-md --input FILE --slot codex|claude [--queue --expected-digest 値]
             ai compare [--run-id ID] / ai evaluate [--from] [--to] [--top K] [--model] [--sector] [--paper-only]
             ai try、ai confirm（選択内容のJSONを標準入力で渡す）
             ai service --receipt ID --service 名前
設定         settings [--set JSON] / api-key（標準入力） / session --day 日付 --open HH:MM --close HH:MM
             favorite --code コード --on|--off / timers status|apply|enable|disable / diagnose [--clients]
保守         recover / backup / restore --input FILE
             log [--lines N] [--problems] / log export --output FILE [--overwrite]
デモ         demo / demo outcomes。ほかのコマンドも --demo または --demo-dir DIR でデモ領域を使う
";

static CANCELLED: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();
/// 進捗をJSON Linesで出す。中止の信号を受けたら次の区切りで処理を止める。
struct Lines(Mutex<Option<(String, Instant)>>, Mutex<Vec<String>>);
impl Progress for Lines {
    fn tick(&self, stage: &str, done: Option<u64>, total: Option<u64>) -> Result<()> {
        if CANCELLED.get().is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(Error::new(
                Kind::Cancelled,
                "CANCELLED",
                "中止しました。直前の正常版はそのまま残っています",
            ));
        }
        let mut seen = self.1.lock().unwrap();
        if stage != "wait" && !seen.iter().any(|s| s == stage) {
            seen.push(stage.into());
            log::info("stage", json!({"stage": stage, "total": total}));
        }
        let mut last = self.0.lock().unwrap();
        let recent = last
            .as_ref()
            .is_some_and(|(s, t)| s == stage && t.elapsed() < Duration::from_millis(100));
        if !recent {
            emit(
                &json!({"run_id": null, "stage": stage, "done": done, "total": total, "status": "running", "error_code": null}),
            );
            *last = Some((stage.into(), Instant::now()));
        }
        Ok(())
    }
}
/// 受け手が先に終了しても異常終了しない。
fn emit(v: &V) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{v}").and_then(|()| o.flush());
}
fn stdin() -> Result<String> {
    let mut s = String::new();
    std::io::stdin()
        .take(1 << 20)
        .read_to_string(&mut s)
        .or_input("標準入力")?;
    Ok(s)
}
fn choice() -> Result<Choice> {
    serde_json::from_str(&stdin()?).or_input("選択内容")
}
/// 進捗と確定IDの形式で返す更新系コマンド
fn updates(a: &Args) -> bool {
    let w: Vec<_> = a.words.iter().map(String::as_str).collect();
    match w[..] {
        ["settings"] => a.get("set").is_some(),
        ["timers", x] => x != "status",
        ["ai", x] => !matches!(x, "compare" | "evaluate" | "try"),
        [x, ..] => !matches!(
            x,
            "status"
                | "view"
                | "detail"
                | "history"
                | "backtest-result"
                | "quality"
                | "diagnose"
                | "log"
        ),
        [] => false,
    }
}
fn open(a: &Args) -> Result<App> {
    let mut paths = Paths::user()?;
    let wants = a.has("demo") || a.words.first().is_some_and(|w| w == "demo");
    let demo = match a.get("demo-dir") {
        Some(_) => Some(a.path("demo-dir")?),
        None => wants.then(|| paths.demo()),
    };
    if let Some(d) = &demo {
        paths = Paths::under(d);
    }
    let p: Box<dyn Progress> = if updates(a) {
        Box::new(Lines(Mutex::new(None), Mutex::default()))
    } else {
        Box::new(Quiet)
    };
    App::open(paths, demo, Arc::new(SystemClock), p)
}
fn run(a: &Args, app: App) -> Result<V> {
    let mut app = app;
    let words: Vec<_> = a.words.iter().map(String::as_str).collect();
    let top = a.number::<usize>("top")?;
    let default_top = app.settings.top as usize;
    let text = |n: &str| a.get(n).map(String::from);
    match words[..] {
        ["demo"] => app.setup_demo(),
        ["demo", "outcomes"] => app.demo_outcomes(),
        ["import"] => {
            let _lock = app.job_lock()?;
            app.import_dir(&a.path("dir")?, a.has("preview"))
        }
        ["import-events"] => {
            let _lock = app.job_lock()?;
            app.import_events(&a.path("input")?, a.has("preview"))
        }
        ["sync-financials"] => {
            let _lock = app.job_lock()?;
            app.job("sync-financials", None, || {
                Ok((
                    app.sync_financials(a.need("from")?, a.need("to")?, a.has("refresh"))?,
                    None,
                ))
            })
        }
        ["sync"] => {
            let _lock = app.job_lock()?;
            app.job("sync", None, || {
                Ok((app.sync(a.need("from")?, a.need("to")?)?, None))
            })
        }
        ["daily"] => {
            let dir = a.get("dir").map(|_| a.path("dir")).transpose()?;
            let mut v = app.daily(DailyOptions {
                dir: dir.as_deref(),
                scheduled: a.has("scheduled"),
                retry: a.has("retry-pending"),
            })?;
            if v["status"] == "ok" {
                // バックアップの失敗は確定済みの順位を取り消さない。
                match app.backup() {
                    Ok(b) => v["backup"] = b["backup"].clone(),
                    Err(e) => {
                        v["warning"] = json!(format!("バックアップに失敗しました: {}", e.message))
                    }
                }
            }
            Ok(v)
        }
        ["backtest-run"] => {
            let _lock = app.job_lock()?;
            app.job("backtest", None, || {
                Ok((app.run_plan(a.number("id")?.unwrap_or(0))?, None))
            })
        }
        ["backtest"] => {
            let _lock = app.job_lock()?;
            let portfolio = match a.number("capital")? {
                Some(capital) => Some(PortfolioOptions {
                    capital,
                    lot: a.number("lot")?.unwrap_or(100),
                    daily_bp: a.number("daily-bp")?.unwrap_or(2000),
                    allow_duplicates: a.has("allow-duplicates"),
                }),
                None if a.get("lot").is_some()
                    || a.get("daily-bp").is_some()
                    || a.has("allow-duplicates") =>
                {
                    return Err(Error::input("ARGS", "資金検証には--capitalが必要です"));
                }
                None => None,
            };
            let opt = BacktestOptions {
                from: a.need("from")?.into(),
                to: a.need("to")?.into(),
                top: top.unwrap_or(default_top),
                fee_bp: a.number("fee")?,
                min_sigma: a.number::<f64>("min-volatility")?.map(|v| v / 100.),
                select_until: text("select-until"),
                max_sigma: a.number::<f64>("max-volatility")?.map(|v| v / 100.),
                ranking: match a.get("ranking") {
                    None => None,
                    Some("separate") => Some(Ranking::Separate),
                    Some("legacy") => Some(Ranking::Legacy),
                    _ => return Err(Error::input("ARGS", "--rankingはseparateまたはlegacyです")),
                },
                financials: match a.get("financials") {
                    None => None,
                    Some("on") => Some(true),
                    Some("off") => Some(false),
                    _ => return Err(Error::input("ARGS", "--financialsはonまたはoffです")),
                },
                train_days: a.number("train-days")?,
                compare: a.has("compare"),
                reconstruct_events: a.has("reconstruct-events"),
                portfolio,
            };
            if a.has("plan-only") {
                app.plan_backtest(&opt)
            } else {
                app.job("backtest", None, || Ok((app.backtest(&opt)?, None)))
            }
        }
        ["status"] => app.status(),
        ["view"] => {
            let kind = a.get("kind").unwrap_or("base");
            if !matches!(kind, "base" | "final") {
                return Err(Error::input("ARGS", "--kindはbaseまたはfinalです"));
            }
            app.view(a.get("run-id"), kind, a.number("selection")?)
        }
        ["detail"] => app.detail(a.need("run-id")?, a.need("code")?),
        ["history"] => app.history(
            a.get("from"),
            a.get("to"),
            top.unwrap_or(default_top).max(1),
        ),
        ["backtest-result"] => {
            let id = a.number("id")?.unwrap_or(0);
            match a.get("output") {
                Some(_) => app.export_backtest(id, &a.path("output")?, a.has("overwrite")),
                None => app.backtest_result(id),
            }
        }
        ["quality"] => app.quality_report(a.need("from")?, a.need("to")?),
        ["confirm-drop"] => app.confirm_drop(
            a.need("day")?,
            a.need("market")?,
            a.need("version")?,
            a.need("reason")?,
        ),
        ["settings"] => {
            if let Some(s) = a.get("set") {
                let p: SettingsPatch = serde_json::from_str(s).or_input("設定")?;
                app.change_settings(p)?;
            }
            let mut v = json!({"settings": app.settings, "events":app.event_status()?, "api_key_saved": app.has_api_key(), "demo": app.demo});
            let today = app.now().date_naive();
            v["sync_ranges"] = json!({
                "jquants-free": plan_range(today, true),
                "jquants-light": plan_range(today, false),
                "db": plan_range(today, false),
            });
            v["sessions"] = json!(app
                .store
                .calendar(&app.settings.source)?
                .sessions
                .iter()
                .map(|(d, s)| json!({"day": d, "open": s.open.format("%H:%M").to_string(), "close": s.close.format("%H:%M").to_string()}))
                .collect::<Vec<_>>());
            Ok(v)
        }
        ["api-key"] => app.save_api_key(&stdin()?),
        ["session"] => app.set_session(a.need("day")?, a.need("open")?, a.need("close")?),
        ["favorite"] => {
            if a.has("on") == a.has("off") {
                return Err(Error::input("ARGS", "--onまたは--offを指定してください"));
            }
            app.set_favorite(a.need("code")?, a.has("on"))
        }
        ["timers", action] => system::timers(&app, action),
        ["diagnose"] => system::diagnose(&app, a.has("clients")),
        ["recover"] => app.recover(),
        ["backup"] => app.backup(),
        ["restore"] => {
            let lock = app.job_lock()?;
            let r = app.restore(&a.path("input")?);
            drop(lock);
            r
        }
        ["ai", "publish"] => app.publish(a.get("run-id"), a.has("reissue")),
        ["ai", "cancel"] => app.cancel_request(),
        ["ai", "collect"] => app.collect(),
        ["ai", "close-due"] => Ok(json!({"closed": app.close_due()?})),
        ["ai", "compare"] => app.compare(a.get("run-id")),
        ["ai", "export-md"] => app.export_md(&a.path("output")?, a.has("overwrite")),
        ["ai", "import-md"] => app.import_md(
            &a.path("input")?,
            a.need("slot")?,
            a.has("queue"),
            a.get("expected-digest"),
        ),
        ["ai", "try"] => app.try_selection(&choice()?),
        ["ai", "confirm"] => app.confirm(&choice()?),
        ["ai", "evaluate"] => app.ai_evaluation(&EvalFilter {
            from: text("from"),
            to: text("to"),
            model: text("model"),
            sector: text("sector"),
            paper_only: a.has("paper-only"),
            top: top.unwrap_or(default_top).max(1),
        }),
        ["ai", "service"] => app.label_service(a.need("receipt")?, a.need("service")?),
        _ => Err(Error::input(
            "ARGS",
            format!("不明なコマンドです: {}", words.join(" ")),
        )),
    }
}
/// 開発・試験用の人工CSV。DBは開かない。
fn synthetic(a: &Args) -> Result<V> {
    let days = a.number("days")?.unwrap_or(400usize);
    let codes = a.number("codes")?.unwrap_or(100usize);
    let last = a.need("last")?.parse().or_input("日付")?;
    let s = stockrank_market_data::synthetic::Synthetic::new(last, days, codes);
    let out = a.path("output")?;
    if out.exists() {
        return Err(Error::input("EXISTS", "出力先が既にあります"));
    }
    s.write(&out, 0, days - 1)?;
    Ok(json!({"output": out, "days": days, "codes": codes}))
}
fn main() {
    let flag = Arc::new(AtomicBool::new(false));
    for s in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        let _ = signal_hook::flag::register(s, flag.clone());
    }
    let _ = CANCELLED.set(flag);
    let a = Args::parse(std::env::args().skip(1));
    if a.as_ref()
        .is_ok_and(|a| a.words.is_empty() || a.has("help"))
    {
        print!("{HELP}");
        return;
    }
    let update = a.as_ref().is_ok_and(updates);
    start_log(a.as_ref().ok());
    let began = Instant::now();
    let what = a.as_ref().map_or(json!(null), describe);
    // 結果が出ないまま止まっても追えるよう、長い処理は開始も残す。
    let long = a.as_ref().is_ok_and(|a| {
        a.words.first().is_some_and(|w| {
            matches!(
                w.as_str(),
                "import"
                    | "import-events"
                    | "sync"
                    | "sync-financials"
                    | "daily"
                    | "backtest"
                    | "backtest-run"
                    | "backup"
                    | "restore"
            )
        })
    });
    if long {
        log::info("start", json!({"command": what}));
    }
    let r = a.and_then(|a| {
        if a.words == ["synthetic"] {
            return synthetic(&a);
        }
        // DBを開けないときにも使えるようにする。
        if a.words.first().is_some_and(|w| w == "log") {
            return logs(&a);
        }
        let app = open(&a)?;
        run(&a, app)
    });
    finish(&what, &r, update, long, began.elapsed());
    let code = match r {
        Ok(v) if update => {
            let status = v["status"].as_str().unwrap_or("ok").to_string();
            emit(
                &json!({"run_id": v["run_id"], "stage": "done", "done": null, "total": null, "status": status,
                "error_code": null, "result": v}),
            );
            0
        }
        Ok(v) => {
            emit(&v);
            0
        }
        Err(e) => {
            eprintln!("{e}");
            let status = if e.kind == Kind::Cancelled {
                "cancelled"
            } else {
                "failed"
            };
            emit(
                &json!({"run_id": null, "stage": "done", "done": null, "total": null, "status": status,
                "error_code": e.code, "message": e.message}),
            );
            e.exit_code()
        }
    };
    std::process::exit(code);
}
/// 記録先。デモの記録は実運用と分ける。
fn state_of(a: Option<&Args>) -> Option<PathBuf> {
    let paths = Paths::user().ok()?;
    let demo = match a {
        Some(a) if a.get("demo-dir").is_some() => Some(a.path("demo-dir").ok()?),
        Some(a) if a.has("demo") || a.words.first().is_some_and(|w| w == "demo") => {
            Some(paths.demo())
        }
        _ => None,
    };
    Some(demo.map_or(paths.state, |d| Paths::under(&d).state))
}
fn start_log(a: Option<&Args>) {
    if let Some(a) = a.filter(|a| a.words.first().is_some_and(|w| w == "api-key")) {
        // 引数に誤ってキーを書いた場合も残さない。
        a.words[1..].iter().for_each(|w| log::secret(w));
    }
    if let Some(p) = state_of(a) {
        log::init(&p, "stockrank");
    }
}
fn describe(a: &Args) -> V {
    json!({"words": a.words, "options": a.values})
}
fn finish(what: &V, r: &Result<V>, update: bool, long: bool, took: Duration) {
    let mut f = json!({"command": what, "ms": took.as_millis() as u64});
    match r {
        Ok(v) => {
            // 画面が定期的に行う参照と空の回収は、遅いときだけ残す。
            let quiet = !update
                || matches!(what["words"][0].as_str(), Some("recover"))
                || what["words"][1] == "collect" && v["added"].as_array().is_none_or(Vec::is_empty);
            if quiet && !long && took < Duration::from_secs(2) {
                return;
            }
            f["exit"] = json!(0);
            for k in [
                "status",
                "run_id",
                "day",
                "candidates",
                "fetched_days",
                "message",
                "added",
                "problems",
            ] {
                if !v[k].is_null() {
                    f[k] = v[k].clone();
                }
            }
            log::info("end", f);
        }
        Err(e) => {
            f["exit"] = json!(e.exit_code());
            f["code"] = json!(e.code);
            f["message"] = json!(e.message);
            if e.kind == Kind::Cancelled {
                log::warn("end", f);
            } else {
                log::error("end", f);
            }
        }
    }
}
fn logs(a: &Args) -> Result<V> {
    let state =
        state_of(Some(a)).ok_or_else(|| Error::input("HOME", "HOMEが設定されていません"))?;
    let lines = a.number::<usize>("lines")?;
    match a.words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["log"] => Ok(json!({"directory": state.join("logs"),
            "entries": log::read(&state, lines.unwrap_or(50), a.has("problems"))})),
        ["log", "export"] => export_logs(a, &state, lines.unwrap_or(20_000)),
        _ => Err(Error::input(
            "ARGS",
            "log または log export を指定してください",
        )),
    }
}
/// 診断に必要な情報を1つの文書にまとめる。ホームの場所は ~ に置き換え、APIキーは含めない。
fn export_logs(a: &Args, state: &Path, lines: usize) -> Result<V> {
    let to = a.path("output")?;
    if to.exists() && !a.has("overwrite") {
        return Err(Error::input(
            "EXISTS",
            "既存のファイルがあります。上書きする場合は --overwrite を指定してください",
        ));
    }
    let entries = log::read(state, lines, false);
    let mut out = format!(
        "Stock Rank 診断情報\n作成 {}\n版 {}\n",
        stockrank_domain::time::precise(stockrank_domain::Clock::now(&SystemClock)),
        env!("CARGO_PKG_VERSION")
    );
    for f in ["/etc/debian_version", "/proc/sys/kernel/osrelease"] {
        out += &format!(
            "{f}: {}\n",
            std::fs::read_to_string(f).unwrap_or_default().trim()
        );
    }
    match open(a) {
        Ok(app) => {
            if let Ok(k) = app.api_key() {
                log::secret(&k);
            }
            out += &format!(
                "\n== 設定\n{}\nAPIキー: {}\n",
                json!(app.settings),
                if app.has_api_key() {
                    "登録済み"
                } else {
                    "未登録"
                }
            );
            out += &format!(
                "\n== 状態\n{}\n",
                app.status().unwrap_or_else(|e| json!(e.to_string()))
            );
        }
        Err(e) => out += &format!("\n== 状態\nDBを開けません: {e}\n"),
    }
    out += &format!("\n== 記録（{}行、古い順）\n", entries.len());
    for e in &entries {
        out += &format!("{e}\n");
    }
    // 以前の版が残したエラーの記録
    if let Ok(old) = std::fs::read_to_string(state.join("stockrank.log")) {
        out += &format!("\n== 旧形式のエラー記録\n{old}");
    }
    let mut out = log::redact(&out);
    if let Some(h) = std::env::var("HOME").ok().filter(|h| h.len() > 1) {
        out = out.replace(&h, "~");
    }
    stockrank_engine::write_file(&to, out.as_bytes(), a.has("overwrite"))?;
    Ok(json!({"output": to, "entries": entries.len()}))
}

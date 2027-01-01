//! 過去検証の条件固定と期間の重複判定。株価を読み込む前に条件を保存する。
use crate::{
    primary::{NEEDED, TRAIN_DAYS},
    App, PortfolioOptions,
};
use chrono::NaiveDate;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as V};
use stockrank_domain::{time::precise, Context, Error, Ranking, Result, Settings, ALGORITHM};
use stockrank_store::sql;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BacktestOptions {
    pub from: String,
    pub to: String,
    pub top: usize,
    pub fee_bp: Option<u32>,
    pub min_sigma: Option<f64>,
    pub max_sigma: Option<f64>,
    pub ranking: Option<Ranking>,
    pub financials: Option<bool>,
    pub train_days: Option<usize>,
    pub compare: bool,
    pub reconstruct_events: bool,
    pub portfolio: Option<PortfolioOptions>,
    /// 条件選択の最終基準日。以後5営業日を空けて評価する。
    pub select_until: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Plan {
    pub opt: BacktestOptions,
    pub cfg: Settings,
    pub algorithm: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub eval_from: NaiveDate,
    pub split: Option<NaiveDate>,
    pub window: usize,
}
impl Plan {
    pub fn needed(&self) -> usize {
        self.window + (NEEDED - TRAIN_DAYS)
    }
    pub fn params(&self) -> V {
        let opt = &self.opt;
        let cfg = &self.cfg;
        json!({
            "from":self.from, "to":self.to, "top":opt.top, "select_until":self.split,
            "evaluation_from":self.eval_from,"source":cfg.source,"train_days":self.window,
            "conditions":cfg.fingerprint(),"algorithm":self.algorithm,"minute":cfg.minute,
            "ranking":cfg.ranking,"risk":cfg.risk,"fee_bp":cfg.fee_bp,
            "min_sigma":cfg.min_sigma,"max_sigma":cfg.max_sigma,"financials":cfg.financials,
            "compare":opt.compare,"reconstruct_events":opt.reconstruct_events,"portfolio":opt.portfolio,
        })
    }
}

impl App {
    pub fn backtest_range(&self) -> Result<Option<(NaiveDate, NaiveDate)>> {
        self.validation_range(NEEDED)
    }
    fn validation_range(&self, needed: usize) -> Result<Option<(NaiveDate, NaiveDate)>> {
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
        Ok((days.len() >= needed + 5).then(|| (days[needed - 1], days[days.len() - 6])))
    }
    fn prepare(&self, opt: &BacktestOptions) -> Result<Plan> {
        self.live_only()?;
        if opt.top == 0 {
            return Err(Error::input("TOP", "上位件数は正の整数です"));
        }
        if let Some(p) = &opt.portfolio {
            p.validate()?;
        }
        let window = opt.train_days.unwrap_or(TRAIN_DAYS);
        if !(200..=2520).contains(&window) {
            return Err(Error::input("TRAIN_DAYS", "学習期間は200〜2520営業日です"));
        }
        let mut cfg = self.settings.clone();
        cfg.fee_bp = opt.fee_bp.unwrap_or(cfg.fee_bp);
        cfg.min_sigma = opt.min_sigma.unwrap_or(cfg.min_sigma);
        cfg.max_sigma = opt.max_sigma.unwrap_or(cfg.max_sigma);
        cfg.ranking = opt.ranking.unwrap_or(cfg.ranking);
        cfg.financials = opt.financials.unwrap_or(cfg.financials);
        // 画面と外部連携の設定は計画に含めない。
        cfg.import_dir.clear();
        cfg.price_db.clear();
        cfg.mcp = false;
        cfg.budget = None;
        cfg.validate()?;
        if opt.compare && cfg.min_sigma > cfg.max_sigma {
            return Err(Error::input(
                "SETTINGS",
                "分離方式との比較には変動率の下限以上の上限が必要です",
            ));
        }
        let day = |s: &str| s.parse::<NaiveDate>().or_input("日付");
        let (from, to) = (day(&opt.from)?, day(&opt.to)?);
        if from > to {
            return Err(Error::input("RANGE", "開始日は終了日以前にしてください"));
        }
        let split = opt.select_until.as_deref().map(day).transpose()?;
        let eval_from = if let Some(s) = split {
            let cal = self.store.calendar(&cfg.source)?;
            if s < from || s >= to || cal.is_business(s) != Some(true) {
                return Err(Error::input(
                    "SPLIT",
                    "条件選択の最終日は期間内の営業日にしてください",
                ));
            }
            let first = cal.after(s, 6)?;
            if first > to {
                return Err(Error::input(
                    "SPLIT",
                    "5営業日の空白後に評価できる基準日がありません",
                ));
            }
            first
        } else {
            from
        };
        Ok(Plan {
            cfg,
            opt: opt.clone(),
            from,
            to,
            eval_from,
            split,
            window,
            algorithm: ALGORITHM.into(),
        })
    }

    pub(crate) fn check_period(&self, plan: &Plan) -> Result<()> {
        let (first, last) = self.validation_range(plan.needed())?.ok_or_else(|| {
            Error::calc(
                "HISTORY",
                format!("過去検証には{}営業日の履歴が必要です", plan.needed() + 5),
            )
        })?;
        if plan.from < first || plan.to > last {
            return Err(Error::input(
                "RANGE",
                format!("検証できる基準日は{first}から{last}までです"),
            ));
        }
        Ok(())
    }

    fn register_plan(&self, plan: &Plan) -> Result<i64> {
        let tx = self.write()?;
        tx.execute("INSERT INTO backtest_plans(created_at,params,evaluation_from,evaluation_to) VALUES (?,?,?,?)",
            params![precise(self.now()),serde_json::to_string(plan).or_store("検証条件")?,
                plan.eval_from.to_string(),plan.to.to_string()]).map_err(sql)?;
        let id = tx.last_insert_rowid();
        tx.commit().map_err(sql)?;
        Ok(id)
    }

    /// データの追加前にも固定できる。条件を変える場合は新しい計画にする。
    pub fn plan_backtest(&self, opt: &BacktestOptions) -> Result<V> {
        let plan = self.prepare(opt)?;
        let id = self.register_plan(&plan)?;
        Ok(json!({"plan_id":id,"params":plan.params()}))
    }

    pub fn run_plan(&self, id: i64) -> Result<V> {
        self.live_only()?;
        let (raw, done): (String, Option<i64>) = self
            .store
            .db
            .query_row(
                "SELECT params,result_id FROM backtest_plans WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::input("UNKNOWN_PLAN", "指定された計画はありません"))?;
        if let Some(result) = done {
            return self.backtest_result(result);
        }
        let plan: Plan = serde_json::from_str(&raw).or_store("検証条件")?;
        if plan.algorithm != ALGORITHM || plan.cfg.source != self.settings.source {
            return Err(Error::input(
                "PLAN",
                "計画の計算方式またはデータ源が現在のものと異なります",
            ));
        }
        self.check_period(&plan)?;
        self.execute_plan(id, plan)
    }

    pub fn backtest(&self, opt: &BacktestOptions) -> Result<V> {
        let plan = self.prepare(opt)?;
        self.check_period(&plan)?;
        self.execute_plan(self.register_plan(&plan)?, plan)
    }

    /// どのデータ源であっても既に見た同じ暦日は未知としない。条件・入力とも同一なら再現と区別する。
    pub(crate) fn finish_plan(&self, id: i64, plan: &Plan, mut body: V) -> Result<V> {
        let tx = self.write()?;
        let params = body["params"].to_string();
        let previous:Option<i64>=tx.query_row(
            "SELECT id FROM backtests WHERE coalesce(json_extract(params,'$.observed_until'),json_extract(params,'$.to'))>=?1
            AND json_extract(params,'$.from')<=?2 ORDER BY id DESC LIMIT 1",
            params![plan.eval_from.to_string(),plan.to.to_string()],|r|r.get(0)).optional().map_err(sql)?;
        let same: Option<i64> = tx
            .query_row(
                "SELECT id FROM backtests WHERE params=? ORDER BY id DESC LIMIT 1",
                [&params],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        let label = if same.is_some() {
            "同一条件・同一入力の再現"
        } else if previous.is_some() {
            "既検証期間と重複・探索用"
        } else if plan.split.is_some() {
            "このDBで初回の分割評価"
        } else {
            "期間未分割"
        };
        body["plan_id"] = json!(id);
        body["exploratory"] = json!(previous.is_some() && same.is_none());
        body["validation"] = json!({"label":label,"overlap_id":previous,"repeat_of":same,
            "first_holdout":plan.split.is_some() && previous.is_none()});
        tx.execute(
            "INSERT INTO backtests(at,params,body) VALUES(?,?,?)",
            params![precise(self.now()), params, body.to_string()],
        )
        .map_err(sql)?;
        let result = tx.last_insert_rowid();
        let changed = tx
            .execute(
                "UPDATE backtest_plans SET result_id=? WHERE id=? AND result_id IS NULL",
                params![result, id],
            )
            .map_err(sql)?;
        if changed != 1 {
            return Err(Error::input("PLAN", "この計画はすでに実行されています"));
        }
        body["id"] = json!(result);
        tx.commit().map_err(sql)?;
        Ok(body)
    }
}

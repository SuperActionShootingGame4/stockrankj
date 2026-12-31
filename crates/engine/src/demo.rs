use crate::{
    daily::Draft,
    outcome::{Outcome, Outcomes, State},
    primary::Forecast,
    App,
};
use serde_json::{json, Value as V};
use stockrank_ai_contract::{check_context, DEMO_CONTEXT};
use stockrank_domain::{
    rank::rank, time::parse_stamp, Context, Error, Prediction, Result, Settings, Window,
};
use stockrank_forecast::Model;

/// 17.5の内部データ: T終値、20日売買代金中央値、T+1始値、T+5終値
const INTERNAL: [[f64; 4]; 3] = [
    [2000., 3e8, 2000., 2040.],
    [1240., 2e8, 1250., 1225.],
    [860., 1.5e8, 850., 850.],
];
impl App {
    /// 17章の架空データを専用領域へ用意する。学習済み出力を固定した試験用で、係数は持たない。
    pub fn setup_demo(&self) -> Result<V> {
        if !self.demo {
            return Err(Error::input("DEMO", "デモ専用の保存先が必要です"));
        }
        let raw: V = serde_json::from_str(DEMO_CONTEXT).or_input("デモ")?;
        let cx = check_context(&raw, true)?;
        let settings = Settings::default();
        let mut rows: Vec<_> = cx
            .candidates
            .iter()
            .zip(INTERNAL)
            .map(|(c, v)| Prediction {
                code: c.code.clone(),
                name: c.name.clone(),
                market: "0111".into(),
                sector: c.sector.clone(),
                close: v[0],
                median: v[1],
                target: c.base_target_yen,
                trade: c.base_trade_bp as f64 / 10000.,
                sigma: c.sigma_bp as f64 / 10000.,
                source: "base".into(),
                ..Default::default()
            })
            .collect();
        rank(&mut rows, &settings);
        let empty = || Model {
            mean: [0.; stockrank_domain::N_FEATURES],
            sd: [0.; stockrank_domain::N_FEATURES],
            beta: [0.; stockrank_domain::N_FEATURES],
            intercept: 0.,
            rows: 0,
            days: 0,
        };
        let window = Window {
            buy_day: "2026-12-14".parse().or_input("日付")?,
            eval_day: "2026-12-18".parse().or_input("日付")?,
            news_from: Some(parse_stamp(&cx.news_from)?),
            news_cutoff: parse_stamp(&cx.news_cutoff)?,
            entry_at: Some(parse_stamp(&cx.entry_at)?),
            target_at: Some(parse_stamp(&cx.target_at)?),
        };
        let (status, id) = self.activate(&Draft {
            run_id: cx.run_id.clone(),
            day: "2026-12-11".parse().or_input("日付")?,
            source: "demo",
            settings: &settings,
            window: &window,
            snapshot: None,
            forecast: &Forecast {
                rows,
                models: [empty(), empty()],
                exclusions: Default::default(),
            },
            quality: V::Null,
            models: false,
        })?;
        Ok(json!({"status": status, "run_id": id, "directory": self.exchange.dir}))
    }
    /// デモ専用の「実績を表示」。固定した始値と終値を照合する。
    pub fn demo_outcomes(&self) -> Result<V> {
        if !self.demo {
            return Err(Error::input("DEMO", "デモ専用の操作です"));
        }
        let run = self
            .active()?
            .ok_or_else(|| Error::input("NO_RUN", "デモを開始してください"))?;
        if self.outcomes(&run.run_id)?.0.is_none() {
            let mut out = Outcomes::new();
            for (code, v) in ["111A0", "222B0", "333C0"].iter().zip(INTERNAL) {
                let o = Outcome {
                    trade_state: State::Done,
                    price_state: State::Done,
                    trade: Some(v[3] / v[2] - 1. - run.settings.fee()),
                    price: Some(v[3]),
                };
                out.insert((*code).into(), o);
            }
            self.save_outcomes(&run.run_id, 1, "demo", "demo", &out)?;
        }
        Ok(json!({"run_id": run.run_id}))
    }
}

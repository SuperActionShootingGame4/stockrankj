use crate::events::DayEvents;
use std::collections::BTreeMap;
use stockrank_ai_contract::{Candidate, Context, SCHEMA_VERSION};
use stockrank_domain::{
    rank::{rank, to_bp, yen2, ABNORMAL},
    time::{hm, public},
    Error, Prediction, Progress, Result, Settings, Window,
};
use stockrank_forecast::{label, ForecastModel, Model, Moments};
use stockrank_market_data::{market::HISTORY, Market};

/// 一次予測に必要な営業日数
pub const NEEDED: usize = 317;
pub const TRAIN_DAYS: usize = 252;

pub struct Forecast {
    pub rows: Vec<Prediction>,
    pub models: [Model; 2],
    pub exclusions: BTreeMap<String, String>,
}
/// 同一市場データの学習日ごとの集計。異なる入力版の間では共有しない。
#[derive(Default)]
pub(crate) struct Training {
    days: Vec<Option<[Moments; 2]>>,
    window: usize,
}

impl Training {
    pub fn with_window(window: usize) -> Self {
        Self {
            window,
            ..Self::default()
        }
    }
    fn size(&self) -> usize {
        if self.window == 0 {
            TRAIN_DAYS
        } else {
            self.window
        }
    }

    fn models(
        &mut self,
        m: &Market,
        t: usize,
        cfg: &Settings,
        p: &dyn Progress,
    ) -> Result<[Model; 2]> {
        self.days.resize_with(m.days.len(), || None);
        let mut total: [Moments; 2] = Default::default();
        let mut days = [0; 2];
        let window = self.size();
        for i in t - 4 - window..=t - 5 {
            if self.days[i].is_none() {
                p.tick(
                    "train",
                    Some((i + 4 + window - t) as u64),
                    Some(window as u64),
                )?;
                let mut one: [Moments; 2] = Default::default();
                for (code, (x, _)) in &m.samples[i] {
                    let bars = &m.bars[code][i..=i + 5];
                    for (j, stats) in one.iter_mut().enumerate() {
                        if let Some(y) = label(bars, j == 1) {
                            stats.add(x, y);
                        }
                    }
                }
                self.days[i] = Some(one);
            }
            for (j, stats) in self.days[i].as_ref().unwrap().iter().enumerate() {
                days[j] += usize::from(stats.count() > 0);
                total[j].merge(stats);
            }
        }
        Ok([
            total[0].train(days[0], cfg.financials)?,
            total[1].train(days[1], cfg.financials)?,
        ])
    }
}

/// 営業日番号tの時点で確定している値だけを使い、学習から順位付けまでを行う。
pub fn forecast(m: &Market, t: usize, cfg: &Settings, p: &dyn Progress) -> Result<Forecast> {
    forecast_with(
        m,
        t,
        cfg,
        p,
        &DayEvents::default(),
        &mut Training::default(),
    )
}

pub(crate) fn forecast_with(
    m: &Market,
    t: usize,
    cfg: &Settings,
    p: &dyn Progress,
    events: &DayEvents,
    training: &mut Training,
) -> Result<Forecast> {
    let needed = training.size() + NEEDED - TRAIN_DAYS;
    if t + 1 < needed {
        return Err(Error::calc(
            "HISTORY",
            format!("{needed}営業日の履歴が必要です（{}日）", t + 1),
        ));
    }
    m.require(t + 1 - needed, t)?;
    let models = training.models(m, t, cfg, p)?;
    p.tick("predict", None, None)?;
    let valid = |b: &Vec<_>| {
        b[t + 1 - HISTORY..=t]
            .iter()
            .all(stockrank_domain::Bar::valid)
    };
    if !m.master[t].iter().any(|(c, v)| {
        stockrank_market_data::eligible(c, v, &cfg.markets) && m.bars.get(c).is_some_and(valid)
    }) {
        return Err(Error::calc(
            "NO_INPUT",
            "61営業日分の有効な日足を持つ銘柄がありません",
        ));
    }
    let mut rows = Vec::new();
    let mut exclusions = m.exclusions(t, cfg);
    for (code, (x, median)) in &m.samples[t] {
        if events.arranged.contains(code.as_ref()) {
            exclusions.insert(code.to_string(), "整理銘柄".into());
            continue;
        }
        let mut features = *x;
        if !cfg.financials {
            features[stockrank_domain::PRICE_FEATURES..].fill(0.);
        }
        let v = &m.master[t][code];
        let close = m.bars[code][t].c;
        let (a, ca) = models[0].predict(&features);
        let (b, cb) = models[1].predict(&features);
        rows.push(Prediction {
            code: code.to_string(),
            name: v.name.clone(),
            market: v.market.clone(),
            sector: v.sector(),
            close,
            target: close * (1. + a),
            trade: b,
            sigma: x[5],
            median: *median,
            source: "base".into(),
            features: Some(features),
            review: events.review.get(code.as_ref()).cloned(),
            contributions: Some([ca, cb]),
            intercepts: Some([models[0].intercept, models[1].intercept]),
            ..Default::default()
        });
    }
    rank(&mut rows, cfg);
    if !rows.is_empty() && rows.iter().all(|r| r.reason == ABNORMAL) {
        return Err(Error::calc("ABNORMAL", "全銘柄の予測値が異常です"));
    }
    Ok(Forecast {
        rows,
        models,
        exclusions,
    })
}
/// 公開する依頼。順位の先頭から最大30件。発行できない場合は理由を返す。
pub fn context(
    run_id: &str,
    snapshot: &str,
    mode: &str,
    w: &Window,
    cfg: &Settings,
    rows: &[Prediction],
) -> Result<Context> {
    let stop = |s: &str| Err(Error::input("NO_REQUEST", s));
    let (Some(from), Some(entry), Some(target)) = (w.news_from, w.entry_at, w.target_at) else {
        return stop("取引時刻が不明な日があります。設定で日別の開始・終了時刻を登録してください");
    };
    if entry.time() <= hm(8, 0) {
        return stop("取引開始が8時以前のため、AI提案を採用できません");
    }
    let candidates: Vec<_> = rows
        .iter()
        .filter(|r| r.rank.is_some())
        .take(30)
        .enumerate()
        .map(|(i, r)| Candidate {
            code: r.code.clone(),
            name: r.name.clone(),
            sector: r.sector.clone(),
            base_rank: i as i64 + 1,
            base_target_yen: yen2(r.target),
            base_trade_bp: to_bp(r.trade),
            sigma_bp: to_bp(r.sigma),
        })
        .collect();
    if candidates.is_empty() {
        return stop("一次候補が0件です");
    }
    let cx = Context {
        schema_version: SCHEMA_VERSION.into(),
        mode: mode.into(),
        run_id: run_id.into(),
        snapshot_id: snapshot.into(),
        news_from: public(from),
        news_cutoff: public(w.news_cutoff),
        entry_at: public(entry),
        target_at: public(target),
        fee_bp: i64::from(cfg.fee_bp),
        risk_weight: cfg.risk_weight(),
        candidates,
    };
    let v = serde_json::to_value(&cx).map_err(|e| Error::input("NO_REQUEST", e.to_string()))?;
    stockrank_ai_contract::check_context(&v, mode == "demo").map_err(|e| {
        Error::input(
            "NO_REQUEST",
            format!("公開できない値があります: {}", e.message),
        )
    })
}

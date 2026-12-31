use crate::App;
use chrono::NaiveDate;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as V};
use std::collections::BTreeMap;
use stockrank_domain::{sha256, time::precise, Bar, Context, Prediction, Quiet, Result, Settings};
use stockrank_market_data::Market;
use stockrank_store::sql;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    #[serde(rename = "評価済み")]
    Done,
    #[serde(rename = "評価待ち")]
    Waiting,
    #[serde(rename = "データ待ち")]
    Data,
    #[serde(rename = "買付不成立")]
    NoEntry,
    #[serde(rename = "評価不能")]
    Unavailable,
}
impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Done => "評価済み",
            Self::Waiting => "評価待ち",
            Self::Data => "データ待ち",
            Self::NoEntry => "買付不成立",
            Self::Unavailable => "評価不能",
        }
    }
    fn parse(s: &str) -> Self {
        [Self::Done, Self::Waiting, Self::NoEntry, Self::Unavailable]
            .into_iter()
            .find(|v| v.label() == s)
            .unwrap_or(Self::Data)
    }
}
/// trade は費用後の実績騰落率、price は基準日の株数基準に戻した実績終値。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Outcome {
    pub trade_state: State,
    pub price_state: State,
    pub trade: Option<f64>,
    pub price: Option<f64>,
}
impl Outcome {
    pub fn waiting(s: State) -> Self {
        Self {
            trade_state: s,
            price_state: s,
            trade: None,
            price: None,
        }
    }
}
pub type Outcomes = BTreeMap<String, Outcome>;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Seen {
    Unknown,
    Delisted,
    Bar(Bar),
}
pub(crate) fn seen(m: &Market, i: usize, code: &str) -> Seen {
    if m.quality.get(i).is_none_or(|q| q.error.is_some()) {
        return Seen::Unknown;
    }
    match m.bars.get(code).map(|b| b[i]) {
        Some(b) if b.valid() || b.no_trade() => Seen::Bar(b),
        _ if !m.master[i].contains_key(code) => Seen::Delisted,
        _ => Seen::Unknown,
    }
}
/// 基準日 t の銘柄を実績と照合する。today は「評価日が来たか」の判定にだけ使う。
pub fn evaluate(
    rows: &[Prediction],
    m: &Market,
    t: usize,
    days: &[NaiveDate; 6],
    today: NaiveDate,
    fee: f64,
) -> Outcomes {
    rows.iter()
        .map(|r| {
            let see = |i: usize| -> Seen {
                debug_assert!(m.days.get(t + i).is_none_or(|d| *d == days[i]));
                seen(m, t + i, &r.code)
            };
            (r.code.clone(), one(see, days, today, fee))
        })
        .collect()
}
fn one(see: impl Fn(usize) -> Seen, days: &[NaiveDate; 6], today: NaiveDate, fee: f64) -> Outcome {
    let seen: [Seen; 6] = std::array::from_fn(see);
    let end = if today < days[5] {
        Err(State::Waiting)
    } else if seen[1..].contains(&Seen::Delisted) {
        Err(State::Unavailable)
    } else {
        match seen[5] {
            Seen::Bar(b) if b.valid() => Ok(b.c),
            Seen::Bar(_) => Err(State::Unavailable),
            _ => Err(State::Data),
        }
    };
    // from より後の調整係数の積。途中が未取得なら計算しない。
    let factor = |from: usize| {
        seen[from + 1..].iter().try_fold(1., |f, s| match s {
            Seen::Bar(b) => Ok(f * b.factor),
            _ => Err(State::Data),
        })
    };
    let price = end.and_then(|c| Ok(c / factor(0)?));
    let entry = if today < days[1] {
        Err(State::Waiting)
    } else {
        match seen[1] {
            Seen::Bar(b) if b.valid() => Ok(b.o),
            Seen::Bar(_) | Seen::Delisted => Err(State::NoEntry),
            Seen::Unknown => Err(State::Data),
        }
    };
    let trade = entry.and_then(|o| Ok(end? / (o * factor(1)?) - 1. - fee));
    Outcome {
        trade_state: trade.err().unwrap_or(State::Done),
        price_state: price.err().unwrap_or(State::Done),
        trade: trade.ok(),
        price: price.ok(),
    }
}

pub fn mean(v: impl IntoIterator<Item = f64>) -> Option<f64> {
    let (n, sum) = v.into_iter().fold((0u32, 0.), |(n, s), v| (n + 1, s + v));
    (n > 0).then(|| sum / f64::from(n))
}
/// 1日分の成績。rows は確定順位順。上位K件を先に固定し、欠落しても下位を繰り上げない。
pub fn metrics(rows: &[Prediction], out: &Outcomes, universe: &[String], k: usize) -> V {
    let top: Vec<_> = rows.iter().filter(|r| r.rank.is_some()).take(k).collect();
    let get = |c: &str| out.get(c).copied().unwrap_or(Outcome::waiting(State::Data));
    let trades: Vec<_> = top.iter().filter_map(|r| get(&r.code).trade).collect();
    let mut states: BTreeMap<&str, usize> = BTreeMap::new();
    for r in &top {
        *states.entry(get(&r.code).trade_state.label()).or_default() += 1;
    }
    let base = mean(universe.iter().filter_map(|c| get(c).trade));
    let avg = mean(trades.iter().copied());
    let error = |f: &dyn Fn(&Prediction) -> f64| {
        mean(
            top.iter()
                .filter_map(|r| get(&r.code).price.map(|p| 100. * (f(r) - p).abs() / p)),
        )
    };
    let direction: Vec<_> = top
        .iter()
        .filter_map(|r| {
            get(&r.code)
                .trade
                .map(|v| (r.trade > 0.) == (v + r.trade - r.net > 0.))
        })
        .collect();
    let trade_mean = |f: &dyn Fn(&Prediction, f64) -> f64| {
        mean(
            top.iter()
                .filter_map(|r| get(&r.code).trade.map(|v| f(r, v))),
        )
    };
    let worst = top
        .iter()
        .filter_map(|r| get(&r.code).trade.map(|v| (v, &r.code)))
        .min_by(|a, b| a.0.total_cmp(&b.0));
    json!({
        "count": top.len(), "evaluated": trades.len(),
        "wins": trades.iter().filter(|v| **v > 0.).count(),
        "win_rate": mean(trades.iter().map(|v| f64::from(u8::from(*v > 0.)))),
        "mean": avg, "benchmark": base, "difference": avg.zip(base).map(|(a, b)| a - b),
        "states": states, "price_evaluated": top.iter().filter(|r| get(&r.code).price.is_some()).count(),
        "predicted_net": trade_mean(&|r,_|r.net),
        "trade_mae": trade_mean(&|r,v|(r.net-v).abs()),
        "naive_trade_mae": trade_mean(&|r,v|(v + (r.trade-r.net)).abs()),
        "trade_bias": trade_mean(&|r,v|r.net-v),
        "mape": error(&|r| r.target), "naive_mape": error(&|r| r.close),
        "direction_hits": direction.iter().filter(|v| **v).count(), "direction_count": direction.len(),
        "worst": worst.map(|w| w.0), "worst_code": worst.map(|w| w.1),
    })
}
/// 日別の成績を期間でまとめる。日ごとの平均を等しい重みで扱う。
pub fn summarize(days: &[V]) -> V {
    let f = |k: &str| {
        days.iter()
            .filter_map(|d| d[k].as_f64())
            .collect::<Vec<_>>()
    };
    let sum = |k: &str| days.iter().filter_map(|d| d[k].as_u64()).sum::<u64>();
    // 銘柄件数で重み付けし、日によって件数が違っても誤差の平均を保つ。
    let weighted = |k: &str, count: &str| {
        let n = sum(count);
        let s: f64 = days
            .iter()
            .filter_map(|d| Some(d[k].as_f64()? * d[count].as_f64()?))
            .sum();
        (n > 0).then(|| s / n as f64)
    };
    let mut states: BTreeMap<String, u64> = BTreeMap::new();
    for (k, n) in days
        .iter()
        .filter_map(|d| d["states"].as_object())
        .flatten()
    {
        *states.entry(k.clone()).or_default() += n.as_u64().unwrap_or(0);
    }
    let evaluated = sum("evaluated");
    let hits = sum("direction_count");
    json!({
        "days": days.len(), "count": sum("count"), "evaluated": evaluated, "wins": sum("wins"),
        "win_rate": (evaluated > 0).then(|| sum("wins") as f64 / evaluated as f64),
        "mean": mean(f("mean")), "mean_days": f("mean").len(),
        "worst_day": f("mean").into_iter().reduce(f64::min), "worst": f("worst").into_iter().reduce(f64::min),
        "empty_days": days.iter().filter(|d| d["count"] == 0).count(),
        "difference": mean(f("difference")), "difference_days": f("difference").len(),
        "predicted_net": mean(f("predicted_net")), "trade_bias": mean(f("trade_bias")),
        "trade_mae": weighted("trade_mae","evaluated"), "naive_trade_mae": weighted("naive_trade_mae","evaluated"),
        "benchmark": mean(f("benchmark")), "risk_benchmark":mean(f("risk_benchmark")),
        "risk_difference":mean(f("risk_difference")), "risk_difference_days": f("risk_difference").len(),
        "low_volatility":mean(f("low_volatility")), "vs_low_volatility":mean(f("vs_low_volatility")),
        "rank_ic":mean(f("rank_ic")), "rank_ic_days": f("rank_ic").len(),
        "rank_ic_rows":sum("rank_ic_rows"), "review_count":sum("review_count"),
        "arranged_excluded":sum("arranged_excluded"), "event_rows":sum("event_rows"),
        "mape": weighted("mape","price_evaluated"), "naive_mape": weighted("naive_mape","price_evaluated"),
        "direction": (hits > 0).then(|| sum("direction_hits") as f64 / hits as f64), "states": states,
    })
}

impl App {
    /// 実績の変化がある実運用の予測に、新しい評価版を追加する。
    pub fn reconcile(&self) -> Result<usize> {
        let mut q = self
            .store
            .db
            .prepare(
                "SELECT run_id,day,source,settings FROM runs WHERE mode='live' ORDER BY day,run_id",
            )
            .map_err(sql)?;
        let runs: Vec<(String, String, String, String)> = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(sql)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sql)?;
        let today = self.now().date_naive();
        let mut sources = BTreeMap::new();
        let mut added = 0;
        for (run, day, source, settings) in runs {
            if !sources.contains_key(&source) {
                let s = (
                    self.store.calendar(&source)?,
                    self.store.parts(&source, "master", None)?,
                    self.store.parts(&source, "bars", None)?,
                    self.store.confirmations(&source)?,
                );
                sources.insert(source.clone(), s);
            }
            let (cal, master, bars, confirmed) = &sources[&source];
            let t: NaiveDate = day.parse().or_store("基準日")?;
            let Ok(days) = six_days(cal, t) else { continue };
            let mut key = format!("{}{}", today >= days[1], today >= days[5]);
            for d in days {
                key += &stockrank_store::day_version(master.get(&d), bars.get(&d));
                key += if confirmed.iter().any(|c| c.0 == d) {
                    "c"
                } else {
                    ""
                };
            }
            let key = sha256(key.as_bytes())[..24].to_string();
            let old: Option<(i64, String, String)> = self
                .store
                .db
                .query_row(
                    "SELECT version,snapshot_id,digest FROM outcome_versions WHERE run_id=? ORDER BY version DESC LIMIT 1",
                    [&run],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(sql)?;
            if old.as_ref().is_some_and(|o| o.1 == key) || today < days[1] {
                continue;
            }
            let cfg: Settings = serde_json::from_str(&settings).or_store("設定")?;
            let m = Market::build(&days, &cfg, confirmed, &Quiet, |d| {
                self.store.day_data(d, master.get(&d), bars.get(&d))
            })?;
            let out = evaluate(&self.predictions(&run)?, &m, 0, &days, today, cfg.fee());
            let digest = sha256(serde_json::to_string(&out).or_store("実績")?.as_bytes());
            if old.as_ref().is_some_and(|o| o.2 == digest) {
                continue;
            }
            self.save_outcomes(&run, old.map_or(1, |o| o.0 + 1), &key, &digest, &out)?;
            added += 1;
        }
        Ok(added)
    }
    pub(crate) fn save_outcomes(
        &self,
        run: &str,
        version: i64,
        key: &str,
        digest: &str,
        out: &Outcomes,
    ) -> Result<()> {
        let tx = self.write()?;
        tx.execute(
            "INSERT INTO outcome_versions VALUES(?,?,?,?,?)",
            params![run, version, key, digest, precise(self.now())],
        )
        .map_err(sql)?;
        for (code, o) in out {
            tx.execute(
                "INSERT INTO outcomes VALUES(?,?,?,?,?,?,?)",
                params![
                    run,
                    version,
                    code,
                    o.trade_state.label(),
                    o.price_state.label(),
                    o.trade,
                    o.price
                ],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }
    /// 最新の評価版と実績。まだ照合していなければ空。
    pub fn outcomes(&self, run: &str) -> Result<(Option<V>, Outcomes)> {
        let head: Option<(i64, String)> = self
            .store
            .db
            .query_row(
                "SELECT version,at FROM outcome_versions WHERE run_id=? ORDER BY version DESC LIMIT 1",
                [run],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        let Some((version, at)) = head else {
            return Ok((None, Outcomes::new()));
        };
        let mut q = self
            .store
            .db
            .prepare_cached("SELECT code,trade_state,price_state,trade,price FROM outcomes WHERE run_id=? AND version=?")
            .map_err(sql)?;
        let rows = q
            .query_map(params![run, version], |r| {
                Ok((
                    r.get(0)?,
                    Outcome {
                        trade_state: State::parse(r.get_ref(1)?.as_str()?),
                        price_state: State::parse(r.get_ref(2)?.as_str()?),
                        trade: r.get(3)?,
                        price: r.get(4)?,
                    },
                ))
            })
            .map_err(sql)?;
        let map = rows.collect::<rusqlite::Result<_>>().map_err(sql)?;
        Ok((Some(json!({"version": version, "at": at})), map))
    }
    pub fn predictions(&self, run: &str) -> Result<Vec<Prediction>> {
        let mut q = self
            .store
            .db
            .prepare_cached("SELECT body FROM predictions WHERE run_id=? ORDER BY seq")
            .map_err(sql)?;
        let rows = q.query_map([run], |r| r.get::<_, String>(0)).map_err(sql)?;
        rows.map(|r| serde_json::from_str(&r.map_err(sql)?).or_store("予測"))
            .collect()
    }
}
pub(crate) fn six_days(cal: &stockrank_domain::Calendar, t: NaiveDate) -> Result<[NaiveDate; 6]> {
    let mut d = [t; 6];
    for i in 1..6 {
        d[i] = cal.after(d[i - 1], 1)?;
    }
    Ok(d)
}

//! 日ごとの順位相関と、同じ基準日を対にした比較。期間の欠測日は詰めない。
use crate::{
    outcome::{mean, metrics, summarize, Outcomes},
    primary::Forecast,
};
use serde_json::{json, Value as V};
use stockrank_domain::{Ranking, Settings, PRICE_FEATURES};

fn rank_ic(points: &[(f64, f64)]) -> Option<f64> {
    if points.len() < 2 {
        return None;
    }
    // 同値には平均順位を割り当て、平均順位を引いておく。
    let ranks = |value: fn((f64, f64)) -> f64| {
        let mut order: Vec<_> = (0..points.len()).collect();
        order.sort_unstable_by(|&i, &j| value(points[i]).total_cmp(&value(points[j])));
        let mut result = vec![0.; points.len()];
        let mut a = 0;
        while a < order.len() {
            let mut b = a + 1;
            while b < order.len() && value(points[order[a]]) == value(points[order[b]]) {
                b += 1;
            }
            for &j in &order[a..b] {
                result[j] = (a + b) as f64 / 2. - order.len() as f64 / 2.;
            }
            a = b;
        }
        result
    };
    let x = ranks(|v| v.0);
    let y = ranks(|v| v.1);
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let norm = (dot(&x, &x) * dot(&y, &y)).sqrt();
    (norm > 0.).then(|| dot(&x, &y) / norm)
}

pub(crate) fn measure(f: &Forecast, out: &Outcomes, cfg: &Settings, k: usize) -> V {
    let rows = &f.rows;
    let universe: Vec<_> = rows.iter().map(|r| r.code.clone()).collect();
    let mut m = metrics(rows, out, &universe, k);
    let n = rows.iter().take(k).take_while(|r| r.rank.is_some()).count();
    let mut eligible: Vec<_> = rows
        .iter()
        .filter(|r| {
            r.sigma >= cfg.min_sigma && (cfg.ranking == Ranking::Legacy || r.sigma <= cfg.max_sigma)
        })
        .collect();
    eligible.sort_unstable_by(|a, b| {
        a.sigma
            .total_cmp(&b.sigma)
            .then(b.median.total_cmp(&a.median))
            .then(a.code.cmp(&b.code))
    });
    let benchmark = |limit| {
        mean(
            eligible
                .iter()
                .take(limit)
                .filter_map(|r| out.get(&r.code)?.trade),
        )
    };
    let risk = benchmark(eligible.len());
    let low = benchmark(n);
    let points: Vec<_> = rows
        .iter()
        .filter_map(|r| Some((r.trade, out.get(&r.code)?.trade?)))
        .collect();
    let avg = m["mean"].as_f64();
    m["risk_benchmark"] = json!(risk);
    m["risk_difference"] = json!(avg.zip(risk).map(|(a, b)| a - b));
    m["low_volatility"] = json!(low);
    m["vs_low_volatility"] = json!(avg.zip(low).map(|(a, b)| a - b));
    m["rank_ic"] = json!(rank_ic(&points));
    m["rank_ic_rows"] = json!(points.len());
    m["review_count"] = json!(rows.iter().take(n).filter(|r| r.review.is_some()).count());
    m["arranged_excluded"] = json!(f.exclusions.values().filter(|s| *s == "整理銘柄").count());
    m["event_rows"] = json!(rows
        .iter()
        .filter(|r| r
            .features
            .as_ref()
            .is_some_and(|x| x[PRICE_FEATURES..].iter().any(|v| *v != 0.)))
        .count());
    m
}

/// 連続10営業日を単位とする循環ブロック・ブートストラップ。種と反復数は固定。
pub(crate) fn interval(values: &[Option<f64>]) -> Option<[f64; 2]> {
    const BLOCK: usize = 10;
    const N: usize = 2000;
    if values.iter().flatten().count() < 2 * BLOCK {
        return None;
    }
    let mut seed = 20261231_u64;
    let mut samples = Vec::with_capacity(N);
    for _ in 0..N {
        let mut count = 0;
        let mut sum = 0.;
        for offset in (0..values.len()).step_by(BLOCK) {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let start = seed as usize % values.len();
            for j in 0..BLOCK.min(values.len() - offset) {
                if let Some(v) = values[(start + j) % values.len()] {
                    count += 1;
                    sum += v;
                }
            }
        }
        if count > 0 {
            samples.push(sum / f64::from(count));
        }
    }
    samples.sort_by(f64::total_cmp);
    (!samples.is_empty()).then(|| {
        [
            samples[samples.len() / 40],
            samples[samples.len() * 39 / 40],
        ]
    })
}

pub(crate) fn period(rows: &[V], field: impl Fn(&V) -> &V) -> V {
    let metrics: Vec<_> = rows
        .iter()
        .map(&field)
        .filter(|m| m.is_object())
        .cloned()
        .collect();
    let mut summary = summarize(&metrics);
    summary["calendar_days"] = json!(rows.len());
    summary["failed_days"] = json!(rows.len() - metrics.len());
    for key in ["mean", "difference", "risk_difference", "rank_ic"] {
        let v: Vec<_> = rows.iter().map(|r| field(r)[key].as_f64()).collect();
        summary["ci95"][key] = json!(interval(&v));
    }
    summary
}

pub(crate) fn comparisons(rows: &[V], methods: &[&str]) -> V {
    let mut table = json!({});
    for &name in methods {
        table["methods"][name] = period(rows, |r| &r["comparison"][name]);
    }
    for (a, b) in [
        ("separate", "legacy"),
        ("separate_financials", "separate"),
        ("legacy_financials", "legacy"),
        ("separate_financials", "legacy_financials"),
    ] {
        if !(methods.contains(&a) && methods.contains(&b)) {
            continue;
        }
        for key in ["mean", "rank_ic", "trade_mae", "difference"] {
            let diff: Vec<_> = rows
                .iter()
                .map(|r| {
                    let v = &r["comparison"];
                    Some(v[a][key].as_f64()? - v[b][key].as_f64()?)
                })
                .collect();
            table["paired"][format!("{a}_minus_{b}")][key] = json!({
                "mean":mean(diff.iter().flatten().copied()),"days":diff.iter().flatten().count(),"ci95":interval(&diff)
            });
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ties_missing_and_blocks_preserve_the_denominator() {
        assert_eq!(rank_ic(&[(1., 2.), (1., 1.)]), None);
        assert_eq!(rank_ic(&[(1., 2.), (1., 2.), (2., 1.)]), Some(-1.));
        assert_eq!(interval(&[Some(1.); 19]), None);
        assert_eq!(interval(&[Some(1.); 20]), Some([1.; 2]));
        let v = comparisons(
            &[
                json!({"comparison":{"legacy":{"mean":1.},"separate":{"mean":1.5}}}),
                json!({"comparison":{"separate":{"mean":-2.}}}),
            ],
            &["legacy", "separate"],
        );
        assert_eq!(v["paired"]["separate_minus_legacy"]["mean"]["mean"], 0.5);
        assert_eq!(v["paired"]["separate_minus_legacy"]["mean"]["days"], 1);
    }
}

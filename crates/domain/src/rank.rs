use crate::{Features, Ranking, Settings, N_FEATURES, PRICE_FEATURES};
use serde::{Deserialize, Serialize};

/// 05章を通過した1銘柄の予測。reason が空なら候補。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Prediction {
    pub code: String,
    pub name: String,
    pub market: String,
    pub sector: String,
    pub close: f64,
    pub target: f64,
    pub trade: f64,
    pub sigma: f64,
    pub median: f64,
    pub net: f64,
    pub score: f64,
    pub rank: Option<u32>,
    pub reason: String,
    pub source: String,
    /// 監理指定中のとき、警告の出典と公表時点を保持する。
    #[serde(default)]
    pub review: Option<String>,
    #[serde(default, deserialize_with = "read_features")]
    pub features: Option<Features>,
    /// モデルA・Bの標準化特徴量ごとの寄与
    #[serde(default, deserialize_with = "read_contributions")]
    pub contributions: Option<[Features; 2]>,
    pub intercepts: Option<[f64; 2]>,
}
/// 旧版で保存した9列の予測・寄与を読み込む。欠けた価格列は受け付けない。
#[derive(Deserialize)]
#[serde(untagged)]
enum StoredFeatures {
    Current(Features),
    Legacy([f64; PRICE_FEATURES]),
}
impl StoredFeatures {
    fn expand(self) -> Features {
        match self {
            Self::Current(x) => x,
            Self::Legacy(x) => {
                let mut out = [0.; N_FEATURES];
                out[..PRICE_FEATURES].copy_from_slice(&x);
                out
            }
        }
    }
}
pub fn read_vector<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Features, D::Error> {
    Ok(StoredFeatures::deserialize(d)?.expand())
}
fn read_features<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Features>, D::Error> {
    Ok(Option::<StoredFeatures>::deserialize(d)?.map(StoredFeatures::expand))
}
fn read_contributions<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<[Features; 2]>, D::Error> {
    Ok(Option::<[StoredFeatures; 2]>::deserialize(d)?.map(|a| a.map(StoredFeatures::expand)))
}
pub const ABNORMAL: &str = "予測異常";
pub const EXCLUDED: &str = "見送り";
pub const VOLATILE: &str = "変動率が上限超過";
pub const STILL: &str = "変動率が下限未満";

/// 07章の採用条件と並び順。reason に見送り等が入っている行は圏外のままにする。
pub fn rank(rows: &mut [Prediction], cfg: &Settings) {
    for r in rows.iter_mut() {
        r.rank = None;
        r.net = r.trade - cfg.fee();
        r.score = 100. * (r.net - cfg.risk_weight() * r.sigma * 5f64.sqrt());
        if r.reason == EXCLUDED {
            continue;
        }
        let finite = [r.target, r.trade, r.net, r.score, r.sigma]
            .iter()
            .all(|v| v.is_finite());
        r.reason = if !finite || r.trade < -1. || r.target <= 0. {
            ABNORMAL
        } else if r.sigma < cfg.min_sigma {
            STILL
        } else if cfg.ranking == Ranking::Separate && r.sigma > cfg.max_sigma {
            VOLATILE
        } else if r.net <= 0. {
            "費用後が0以下"
        } else if r.score <= 0. {
            "スコアが0以下"
        } else {
            ""
        }
        .into();
    }
    rows.sort_by(|a, b| {
        (!a.reason.is_empty())
            .cmp(&!b.reason.is_empty())
            .then(b.score.total_cmp(&a.score))
            .then(b.net.total_cmp(&a.net))
            .then(b.median.total_cmp(&a.median))
            .then(a.code.cmp(&b.code))
    });
    for (i, r) in rows
        .iter_mut()
        .take_while(|r| r.reason.is_empty())
        .enumerate()
    {
        r.rank = Some(i as u32 + 1);
    }
}

/// 率をbpの整数へ。ちょうど半分は0から遠い側。
pub fn to_bp(v: f64) -> i64 {
    (v * 10000.).round() as i64
}
pub fn yen2(v: f64) -> f64 {
    (v * 100.).round() / 100.
}
/// 小数2桁の公開価格に bp の相対補正を適用し、10進で小数2桁へ丸める。
pub fn adjust_yen(base: f64, delta_bp: i64) -> f64 {
    let raw = (base * 100.).round() as i128 * i128::from(10000 + delta_bp);
    let half = if raw < 0 { -5000 } else { 5000 };
    ((raw + half) / 10000) as f64 / 100.
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(code: &str, trade: f64, sigma: f64) -> Prediction {
        Prediction {
            code: code.into(),
            target: 100.,
            trade,
            sigma,
            median: 1e8,
            ..Default::default()
        }
    }
    #[test]
    fn t08_section7_example_and_ties() {
        let mut v = vec![
            row("444D0", 0.011, 0.022),
            row("333C0", 0.0095, 0.011),
            row("222B0", 0.0155, 0.02),
            row("111A0", 0.013, 0.012),
        ];
        rank(&mut v, &Settings::default());
        let got: Vec<_> = v
            .iter()
            .map(|r| (r.code.as_str(), r.rank, format!("{:+.2}", r.score)))
            .collect();
        assert_eq!(got[0], ("111A0", Some(1), "+0.43".into()));
        assert_eq!(got[1], ("222B0", Some(2), "+0.23".into()));
        assert_eq!(got[2], ("333C0", Some(3), "+0.14".into()));
        assert_eq!(got[3], ("444D0", None, "-0.33".into()));
        let mut v = vec![row("200A0", 0.02, 0.01), row("100A0", 0.02, 0.01)];
        rank(&mut v, &Settings::default());
        assert_eq!(v[0].code, "100A0");
    }
    #[test]
    fn low_volatility_rows_are_excluded_and_ranks_stay_consecutive() {
        let rows = || {
            vec![
                row("111A0", 0.02, 0.0039),
                row("222B0", 0.015, 0.004),
                row("333C0", 0.014, 0.01),
            ]
        };
        let mut v = rows();
        rank(&mut v, &Settings::default());
        assert_eq!((v[0].code.as_str(), v[0].rank), ("111A0", Some(1)));
        let cfg = Settings {
            min_sigma: 0.004,
            ..Default::default()
        };
        let mut v = rows();
        rank(&mut v, &cfg);
        let got: Vec<_> = v.iter().map(|r| (r.code.as_str(), r.rank)).collect();
        assert_eq!(
            got,
            [("222B0", Some(1)), ("333C0", Some(2)), ("111A0", None)]
        );
        assert_eq!(v[2].reason, STILL);
        assert!(!Settings::default().fingerprint().contains("min_sigma"));
        assert_ne!(cfg.fingerprint(), Settings::default().fingerprint());
        for bad in [-0.001, 0.11, f64::NAN] {
            let cfg = Settings {
                min_sigma: bad,
                ..Default::default()
            };
            assert!(cfg.validate().is_err());
        }
    }
    #[test]
    fn t44_fee_applies_once_and_limits_hold() {
        for (fee, net) in [(0, 0.06), (500, 0.01)] {
            let cfg = Settings {
                fee_bp: fee,
                risk: 0.,
                ..Default::default()
            };
            let mut v = vec![row("111A0", 0.06, 0.01)];
            rank(&mut v, &cfg);
            rank(&mut v, &cfg);
            assert!((v[0].net - net).abs() < 1e-12);
        }
        assert!(Settings {
            fee_bp: 501,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert_eq!(adjust_yen(2030., 100), 2050.3);
        assert_eq!(adjust_yen(0.5, 100), 0.51);
        assert_eq!((to_bp(0.00005), to_bp(-0.00005)), (1, -1));
    }
}

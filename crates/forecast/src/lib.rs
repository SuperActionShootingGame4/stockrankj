//! 9特徴量のリッジ回帰。基準日より後の値は入力に使わない。
use nalgebra::{SMatrix, SVector};
use serde::{Deserialize, Serialize};
use stockrank_domain::{Bar, Error, Result};

pub type X = stockrank_domain::Features;
pub const PENALTY: f64 = 0.01;
pub const MIN_ROWS: usize = 20_000;
pub const MIN_DAYS: usize = 200;

pub trait ForecastModel: Sized {
    fn train(data: &[(X, f64)], days: usize) -> Result<Self>;
    /// 予測値と、標準化特徴量ごとの寄与
    fn predict(&self, x: &X) -> (f64, X);
}

/// 末尾を基準日とする61営業日から特徴量と20日売買代金中央値を作る。
pub fn features(b: &[Bar]) -> Option<(X, f64)> {
    if b.len() != 61 || b.iter().any(|v| !v.valid()) {
        return None;
    }
    let mut c = [0.; 61];
    let mut factor = 1.;
    for (i, v) in b.iter().rev().enumerate() {
        c[i] = v.c * factor;
        factor *= v.factor;
    }
    let mut va = b[41..].iter().map(|v| v.va).collect::<Vec<_>>();
    va.sort_by(f64::total_cmp);
    let median = va[9] / 2. + va[10] / 2.;
    let returns: Vec<_> = c.windows(2).take(20).map(|p| p[0] / p[1] - 1.).collect();
    let mean = returns.iter().sum::<f64>() / 20.;
    let sigma = (returns.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / 19.).sqrt();
    let v = b[60];
    let x = [
        returns[0],
        c[0] / c[5] - 1.,
        c[0] / c[20] - 1.,
        c[0] / c[60] - 1.,
        c[0] / (c[..20].iter().sum::<f64>() / 20.) - 1.,
        sigma,
        (v.va / median).ln(),
        v.o / c[1] - 1.,
        (v.h - v.l) / c[1],
    ];
    x.iter().all(|v| v.is_finite()).then_some((x, median))
}

/// 基準日から6営業日分の正解。trade は翌営業日の始値で買う場合。
/// 途中の無約定は許すが、係数が不明なら正解を作らない。
pub fn label(b: &[Bar], trade: bool) -> Option<f64> {
    let start = usize::from(trade);
    if b.len() != 6 || !b[start].valid() || !b[5].valid() {
        return None;
    }
    let p = if trade { b[1].o } else { b[0].c };
    let f = b[start + 1..].iter().map(|v| v.factor).product::<f64>();
    let r = b[5].c / (p * f) - 1.;
    (f.is_finite() && f > 0. && r.is_finite()).then_some(r)
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Model {
    pub mean: X,
    pub sd: X,
    pub beta: X,
    pub intercept: f64,
    pub rows: usize,
    pub days: usize,
}
impl ForecastModel for Model {
    fn train(data: &[(X, f64)], days: usize) -> Result<Self> {
        if days < MIN_DAYS || data.len() < MIN_ROWS {
            return Err(Error::calc(
                "TRAINING",
                format!(
                    "学習データが不足しています（{days}日・{}行、必要は{MIN_DAYS}日・{MIN_ROWS}行）",
                    data.len()
                ),
            ));
        }
        Self::fit(data, days)
    }
    fn predict(&self, x: &X) -> (f64, X) {
        let mut z = self.normalize(x);
        for (v, b) in z.iter_mut().zip(self.beta) {
            *v *= b;
        }
        (self.intercept + z.iter().sum::<f64>(), z)
    }
}
impl Model {
    fn fit(data: &[(X, f64)], days: usize) -> Result<Self> {
        let n = data.len() as f64;
        let mut m = Self {
            mean: [0.; 9],
            sd: [0.; 9],
            beta: [0.; 9],
            intercept: 0.,
            rows: data.len(),
            days,
        };
        let mean_y = data.iter().map(|(_, y)| y).sum::<f64>() / n;
        for j in 0..9 {
            m.mean[j] = data.iter().map(|(x, _)| x[j]).sum::<f64>() / n;
            // 定数列は丸め誤差による微小な分散を持たせず、寄与を0にする。
            if data.iter().any(|(x, _)| x[j] != data[0].0[j]) {
                let ss = data.iter().map(|(x, _)| (x[j] - m.mean[j]).powi(2));
                m.sd[j] = (ss.sum::<f64>() / n).sqrt();
            }
        }
        let mut gram = SMatrix::<f64, 9, 9>::zeros();
        let mut rhs = SVector::<f64, 9>::zeros();
        let mut sum = SVector::<f64, 9>::zeros();
        for (x, y) in data {
            let z = SVector::from(m.normalize(x));
            gram.syger(1., &z, &z, 1.);
            rhs += z * (y - mean_y);
            sum += z;
        }
        for i in 0..9 {
            gram[(i, i)] += n * PENALTY;
        }
        // コレスキー分解は下三角だけを参照する。
        let beta = gram
            .cholesky()
            .ok_or_else(|| Error::calc("REGRESSION", "回帰の方程式を解けません"))?
            .solve(&rhs);
        m.beta = beta.into();
        m.intercept = mean_y - (sum / n).dot(&beta);
        if !m.intercept.is_finite() || m.beta.iter().any(|v| !v.is_finite()) {
            return Err(Error::calc("REGRESSION", "回帰係数が有限値になりません"));
        }
        Ok(m)
    }
    fn normalize(&self, x: &X) -> X {
        std::array::from_fn(|i| {
            if self.sd[i] > 0. {
                (x[i] - self.mean[i]) / self.sd[i]
            } else {
                0.
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_solution() {
        let mut a = [0.1; 9];
        a[0] = -1.;
        let mut b = a;
        b[0] = 1.;
        let m = Model::fit(&[(a, 0.), (b, 0.02)], 2).unwrap();
        assert!((m.intercept - 0.01).abs() < 1e-10);
        assert!((m.beta[0] - 0.01 / 1.01).abs() < 1e-10);
        assert_eq!(m.beta[1], 0.);
        assert!(Model::train(&vec![(a, 0.); 19999], 200).is_err());
        assert!(Model::train(&vec![(a, 0.); 20000], 199).is_err());
        assert!(Model::train(&vec![(a, 0.); 20000], 200).is_ok());
        let (p, z) = m.predict(&b);
        assert!((m.intercept + z.iter().sum::<f64>() - p).abs() < 1e-15);
    }
    fn bar(o: f64, c: f64, factor: f64) -> Bar {
        Bar {
            o,
            h: o.max(c),
            l: o.min(c),
            c,
            vo: 1000.,
            va: 1e9,
            factor,
            idle: false,
        }
    }
    #[test]
    fn t41_split_labels_are_two_percent() {
        for split in [1, 2] {
            let mut b = vec![bar(2000., 2000., 1.); 6];
            for v in &mut b[split..] {
                *v = bar(1000., 1000., 1.);
            }
            b[split].factor = 0.5;
            b[5].c = 1020.;
            b[5].h = 1020.;
            for trade in [false, true] {
                assert!((label(&b, trade).unwrap() - 0.02).abs() < 1e-12);
            }
            // 翌日が無約定でも係数があればAだけは評価できる。
            b[1] = Bar {
                factor: b[1].factor,
                idle: true,
                ..Bar::default()
            };
            assert!((label(&b, false).unwrap() - 0.02).abs() < 1e-12);
            assert!(label(&b, true).is_none());
            b[3].factor = f64::NAN;
            assert!(label(&b, false).is_none());
        }
    }
    #[test]
    fn t06_split_adjusted_return_is_zero() {
        let mut b = vec![bar(2000., 2000., 1.); 61];
        let before = features(&b).unwrap();
        b[60] = bar(1000., 1000., 0.5);
        let (x, _) = features(&b).unwrap();
        assert_eq!((x[0], x[1], x[4], x[7]), (0., 0., 0., 0.));
        assert_eq!(before.0[0], 0.);
    }
}

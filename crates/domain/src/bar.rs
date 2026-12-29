use serde::{Deserialize, Serialize};

/// 調整前の日足。未取得の項目は NaN とし、無約定（idle）と区別する。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    pub o: f64,
    pub h: f64,
    pub l: f64,
    pub c: f64,
    pub vo: f64,
    pub va: f64,
    pub factor: f64,
    pub idle: bool,
}
impl Default for Bar {
    fn default() -> Self {
        Self {
            o: f64::NAN,
            h: f64::NAN,
            l: f64::NAN,
            c: f64::NAN,
            vo: f64::NAN,
            va: f64::NAN,
            factor: f64::NAN,
            idle: false,
        }
    }
}
impl Bar {
    /// O,H,L,C,Vo,Va,AdjFactor の順の10進文字列から作る。
    pub fn parse(row: &[String]) -> Self {
        let n = |i: usize| row[i].parse::<f64>().unwrap_or(f64::NAN);
        Self {
            o: n(0),
            h: n(1),
            l: n(2),
            c: n(3),
            vo: n(4),
            va: n(5),
            factor: n(6),
            idle: row[..6].iter().all(String::is_empty),
        }
    }
    pub fn factor_ok(&self) -> bool {
        self.factor.is_finite() && self.factor > 0.
    }
    pub fn valid(&self) -> bool {
        [self.o, self.h, self.l, self.c, self.vo, self.va]
            .iter()
            .all(|v| v.is_finite() && *v > 0.)
            && self.factor_ok()
            && self.l <= self.o.min(self.c)
            && self.h >= self.o.max(self.c)
    }
    /// 係数まで確認できた明示的な無約定。
    pub fn no_trade(&self) -> bool {
        self.idle && self.factor_ok()
    }
}

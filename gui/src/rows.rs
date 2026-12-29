//! 表の絞り込み・並べ替え・表示文字列。順位そのものは変更しない。
use serde_json::Value as V;
use std::cmp::Ordering;

pub const COLUMNS: [(&str, &str); 17] = [
    ("★", "favorite"),
    ("順位", "rank"),
    ("コード", "code"),
    ("銘柄", "name"),
    ("市場", "market"),
    ("業種", "sector"),
    ("終値", "close"),
    ("予測終値", "target"),
    ("費用後予測", "net"),
    ("日次変動率", "sigma"),
    ("スコア", "score"),
    ("前回順位", "previous"),
    ("概算購入額", "cost"),
    ("実績", "outcome"),
    ("採用元", "source"),
    ("一次順位", "base_rank"),
    ("見送り理由", "reason"),
];
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub text: String,
    pub market: String,
    pub sector: String,
    pub budget: f64,
    pub favorite: bool,
    /// 0は全候補
    pub limit: i32,
    pub outside: bool,
}
#[derive(Default)]
pub struct Rows {
    pub all: Vec<V>,
    pub shown: Vec<usize>,
    pub filter: Filter,
    pub sort: Option<(usize, bool)>,
}
fn half_away(v: f64, digits: i32) -> f64 {
    let k = 10f64.powi(digits);
    (v * k).round() / k
}
fn grouped(v: f64, digits: usize) -> String {
    let s = format!("{:.*}", digits, half_away(v.abs(), digits as i32));
    let (a, b) = s
        .split_once('.')
        .map_or((s.as_str(), None), |(a, b)| (a, Some(b)));
    let mut out = String::new();
    for (i, c) in a.chars().enumerate() {
        if i > 0 && (a.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if let Some(b) = b {
        out = format!("{out}.{b}");
    }
    if v < 0. {
        out.insert(0, '-');
    }
    out
}
pub fn yen(v: f64) -> String {
    let whole = half_away(v, 2).fract() == 0.;
    format!("{}円", grouped(v, if whole { 0 } else { 2 }))
}
pub fn percent(v: f64, sign: bool) -> String {
    let r = half_away(v * 100., 2);
    // 丸めて0に見える非ゼロ値は、符号を残して区別する。
    if r == 0. && v != 0. {
        return format!("{}0.00%未満", if v > 0. { "+" } else { "-" });
    }
    if sign {
        format!("{r:+.2}%")
    } else {
        format!("{r:.2}%")
    }
}
pub fn market(code: &str) -> &str {
    match code {
        "0111" => "プライム",
        "0112" => "スタンダード",
        "0113" => "グロース",
        other => other,
    }
}
pub fn text(r: &V, key: &str) -> String {
    let f = |k: &str| r[k].as_f64();
    let s = |v: &V| match v {
        V::String(s) => s.clone(),
        V::Null => "—".into(),
        v => v.to_string(),
    };
    match key {
        "favorite" => if r[key] == true { "★" } else { "☆" }.into(),
        "market" => market(r[key].as_str().unwrap_or("")).into(),
        "close" | "target" | "cost" => f(key).map_or("—".into(), yen),
        "net" => f(key).map_or("—".into(), |v| percent(v, true)),
        "sigma" => f(key).map_or("—".into(), |v| percent(v, false)),
        "score" => f(key).map_or("—".into(), |v| {
            let r = half_away(v, 2);
            if r == 0. && v != 0. {
                format!("{v:+.1e}")
            } else {
                format!("{r:+.2}")
            }
        }),
        "outcome" => match r[key]["trade"].as_f64() {
            Some(v) => percent(v, true),
            None => s(&r[key]["trade_state"]),
        },
        "source" => match r[key].as_str() {
            Some("codex") => "Codex枠",
            Some("claude") => "Claude枠",
            _ => "一次",
        }
        .into(),
        _ => s(&r[key]),
    }
}
fn order(a: &V, b: &V, key: &str) -> Ordering {
    let v = |r: &V| {
        if key == "outcome" {
            r[key]["trade"].as_f64()
        } else {
            r[key].as_f64()
        }
    };
    match (v(a), v(b)) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        _ => text(a, key).cmp(&text(b, key)),
    }
}
impl Rows {
    pub fn refresh(&mut self) {
        let f = &self.filter;
        let word = f.text.trim().to_lowercase();
        let has = |r: &V, k: &str| {
            r[k].as_str()
                .is_some_and(|s| s.to_lowercase().contains(&word))
        };
        let mut v: Vec<usize> = (0..self.all.len())
            .filter(|&i| {
                let r = &self.all[i];
                let rank = r["rank"].as_i64();
                (rank.is_some() || f.outside)
                    && (f.limit == 0 || rank.is_none_or(|n| n <= i64::from(f.limit)))
                    && (word.is_empty() || has(r, "code") || has(r, "name"))
                    && (f.market.is_empty() || r["market"] == f.market.as_str())
                    && (f.sector.is_empty() || r["sector"] == f.sector.as_str())
                    && (f.budget <= 0. || r["cost"].as_f64().is_some_and(|c| c <= f.budget))
                    && (!f.favorite || r["favorite"] == true)
            })
            .collect();
        if let Some((c, down)) = self.sort {
            let key = COLUMNS[c].1;
            v.sort_by(|&a, &b| {
                let o = order(&self.all[a], &self.all[b], key);
                if down {
                    o.reverse()
                } else {
                    o
                }
            });
        }
        self.shown = v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn t12_filters_and_sorting_keep_the_original_rank() {
        let row = |n: Option<i32>, code: &str, cost: f64, net: f64| json!({"rank":n,"code":code,"name":"架空","market":"0111","sector":"機械","cost":cost,"net":net,"favorite":n==Some(2)});
        let mut r = Rows {
            all: vec![
                row(Some(1), "111A0", 200000., 0.011),
                row(Some(2), "222B0", 124000., 0.0135),
                row(None, "444D0", 1., 0.009),
            ],
            ..Default::default()
        };
        r.refresh();
        assert_eq!(r.shown, [0, 1]);
        r.filter.budget = 150000.;
        r.refresh();
        assert_eq!(text(&r.all[r.shown[0]], "rank"), "2");
        r.filter = Filter {
            outside: true,
            limit: 1,
            ..Default::default()
        };
        r.refresh();
        assert_eq!(r.shown, [0, 2]);
        r.filter = Filter::default();
        r.sort = Some((8, true));
        r.refresh();
        assert_eq!(r.shown, [1, 0]);
    }
    #[test]
    fn display_rounds_half_away_and_keeps_signs() {
        assert_eq!(yen(2050.3), "2,050.30円");
        assert_eq!(yen(200000.), "200,000円");
        assert_eq!(percent(0.011, true), "+1.10%");
        assert_eq!(percent(-0.022, true), "-2.20%");
        assert_eq!(percent(0.00004, true), "+0.00%未満");
        assert_eq!(half_away(-0.125, 2), -0.13);
    }
}

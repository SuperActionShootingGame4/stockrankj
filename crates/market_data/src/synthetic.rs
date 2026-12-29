//! 試験用の決定的な人工データ。実在の銘柄や実績とは関係しない。
use crate::input::{DayPart, KINDS};
use chrono::{Datelike, NaiveDate, Weekday};
use std::{collections::BTreeMap, fs, io::Write, path::Path};
use stockrank_domain::{Context, Result};

pub struct Synthetic {
    pub parts: Vec<DayPart>,
    pub days: Vec<NaiveDate>,
}
struct Rng(u64);
impl Rng {
    /// 0以上1未満
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}
impl Synthetic {
    /// last を最終営業日とする days 営業日 × codes 銘柄。暦は30日先まで作る。
    /// 全銘柄が全日で在籍し、日足有効・流動性合格・係数1になる。
    pub fn new(last: NaiveDate, days: usize, codes: usize) -> Self {
        let weekday = |d: NaiveDate| !matches!(d.weekday(), Weekday::Sat | Weekday::Sun);
        let mut list = Vec::new();
        let mut d = last;
        while list.len() < days {
            if weekday(d) {
                list.push(d);
            }
            d = d.pred_opt().unwrap();
        }
        list.reverse();
        let mut parts = Vec::new();
        for d in list[0]
            .iter_days()
            .take_while(|d| *d <= last + chrono::Duration::days(30))
        {
            let v = if weekday(d) { "1" } else { "0" };
            parts.push(DayPart {
                kind: "calendar",
                day: d,
                rows: [(String::new(), vec![v.to_string()])].into(),
            });
        }
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut price: Vec<f64> = (0..codes).map(|i| 500. + 37. * (i % 100) as f64).collect();
        let mut drift = vec![0.; codes];
        for d in &list {
            let mut master = BTreeMap::new();
            let mut bars = BTreeMap::new();
            for i in 0..codes {
                let code = code(i);
                let market = ["0111", "0112", "0113"][i % 3];
                let sector = ["3600", "3650", "6050", "9050"][i % 4];
                master.insert(
                    code.clone(),
                    [&format!("架空{i:04}"), market, sector, "011", ""]
                        .map(String::from)
                        .to_vec(),
                );
                // 弱い持続性を入れ、特徴量に意味のある関係を持たせる。
                drift[i] = 0.9 * drift[i] + 0.002 * (rng.next() - 0.5);
                let open = price[i] * (1. + 0.01 * (rng.next() - 0.5));
                let close =
                    (open * (1. + drift[i] + 0.02 * (rng.next() - 0.495))).clamp(100., 90_000.);
                let high = open.max(close) * (1. + 0.005 * rng.next());
                let low = open.min(close) * (1. - 0.005 * rng.next());
                price[i] = close;
                let vol = 1_000_000. + (2_000_000. * rng.next()).round();
                let f = |v: f64| format!("{v:.1}");
                // 丸めで高値・安値が始終値の内側に入らないよう外側へ寄せる。
                let row = [
                    f(open),
                    f((high * 10.).ceil() / 10. + 0.1),
                    f((low * 10.).floor() / 10. - 0.1),
                    f(close),
                    format!("{vol:.0}"),
                    format!("{:.0}", vol * close.max(200.)),
                    "1".into(),
                ];
                bars.insert(code, row.to_vec());
            }
            for (kind, rows) in [("master", master), ("bars", bars)] {
                parts.push(DayPart {
                    kind,
                    day: *d,
                    rows,
                });
            }
        }
        Self { parts, days: list }
    }
    pub fn bar_mut(&mut self, day: usize, code: &str) -> Option<&mut Vec<String>> {
        let d = self.days[day];
        self.parts
            .iter_mut()
            .find(|p| p.kind == "bars" && p.day == d)?
            .rows
            .get_mut(code)
    }
    /// 指定した営業日の範囲だけをCSVにする。
    pub fn write(&self, dir: &Path, from: usize, to: usize) -> Result<()> {
        fs::create_dir_all(dir).or_store("人工データ")?;
        for (kind, header) in KINDS {
            let mut out = std::io::BufWriter::new(
                fs::File::create(dir.join(format!("{kind}.csv"))).or_store("人工データ")?,
            );
            writeln!(out, "{header}").or_store("人工データ")?;
            for p in self.parts.iter().filter(|p| p.kind == kind) {
                if kind != "calendar" && !(self.days[from]..=self.days[to]).contains(&p.day) {
                    continue;
                }
                for (code, v) in &p.rows {
                    let r = match kind {
                        "calendar" => writeln!(out, "{},{}", p.day, v[0]),
                        "master" => writeln!(out, "{},{code},{}", p.day, v[..4].join(",")),
                        _ => writeln!(out, "{},{code},{}", p.day, v.join(",")),
                    };
                    r.or_store("人工データ")?;
                }
            }
        }
        Ok(())
    }
}
/// 英字を含む5文字の架空コード
pub fn code(i: usize) -> String {
    let c = b"ABCDEFGHJKLMNPRSTUVWXY"[i % 22] as char;
    format!("{:03}{c}0", 100 + i / 22)
}

use chrono::NaiveDate;
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};
use stockrank_domain::{Bar, Error, Features, Progress, Result, Settings};
use stockrank_forecast::features;

#[derive(Clone, Debug, PartialEq)]
pub struct Instrument {
    pub name: String,
    pub market: String,
    pub sector_code: String,
    pub sector_name: String,
    pub product: String,
}
impl Instrument {
    /// 供給された業種名、33業種コード表、「業種コード＋S33」の順で解決する。
    pub fn sector(&self) -> String {
        if !self.sector_name.is_empty() {
            return self.sector_name.clone();
        }
        SECTORS
            .iter()
            .find(|(c, _)| *c == self.sector_code)
            .map_or_else(
                || format!("業種コード{}", self.sector_code),
                |(_, n)| (*n).into(),
            )
    }
}
/// 東証33業種
const SECTORS: [(&str, &str); 34] = [
    ("0050", "水産・農林業"),
    ("1050", "鉱業"),
    ("2050", "建設業"),
    ("3050", "食料品"),
    ("3100", "繊維製品"),
    ("3150", "パルプ・紙"),
    ("3200", "化学"),
    ("3250", "医薬品"),
    ("3300", "石油・石炭製品"),
    ("3350", "ゴム製品"),
    ("3400", "ガラス・土石製品"),
    ("3450", "鉄鋼"),
    ("3500", "非鉄金属"),
    ("3550", "金属製品"),
    ("3600", "機械"),
    ("3650", "電気機器"),
    ("3700", "輸送用機器"),
    ("3750", "精密機器"),
    ("3800", "その他製品"),
    ("4050", "電気・ガス業"),
    ("5050", "陸運業"),
    ("5100", "海運業"),
    ("5150", "空運業"),
    ("5200", "倉庫・運輸関連業"),
    ("5250", "情報・通信業"),
    ("6050", "卸売業"),
    ("6100", "小売業"),
    ("7050", "銀行業"),
    ("7100", "証券・商品先物取引業"),
    ("7150", "保険業"),
    ("7200", "その他金融業"),
    ("8050", "不動産業"),
    ("9050", "サービス業"),
    ("9999", "その他"),
];
/// 05章の対象母数。内国普通株だけを残し、出資証券2件を除く。
pub fn eligible(code: &str, v: &Instrument, markets: &[String]) -> bool {
    markets.contains(&v.market)
        && v.product == "011"
        && code.ends_with('0')
        && !matches!(code, "83010" | "84210")
}

#[derive(Default)]
pub struct DayData {
    /// 使った入力版。急減の確認記録と照合する。
    pub version: String,
    pub master: Option<Vec<(String, Instrument)>>,
    pub bars: Option<Vec<(String, Bar)>>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct Quality {
    pub day: String,
    pub version: String,
    pub total: usize,
    pub valid: usize,
    pub idle: usize,
    pub missing: usize,
    pub abnormal: usize,
    /// 市場コード別の（対象数、有効日足数）
    pub markets: BTreeMap<String, (usize, usize)>,
    pub dropped: Vec<String>,
    pub error: Option<String>,
}
pub type Code = Arc<str>;
pub struct Market {
    pub days: Vec<NaiveDate>,
    pub bars: BTreeMap<Code, Vec<Bar>>,
    pub master: Vec<BTreeMap<Code, Arc<Instrument>>>,
    pub samples: Vec<BTreeMap<Code, (Features, f64)>>,
    pub quality: Vec<Quality>,
}
/// 61営業日連続の有効日足が必要。
pub const HISTORY: usize = 61;

impl Market {
    /// 営業日順に読み込む。品質の不備は日ごとに記録し、利用側で停止を判断する。
    pub fn build(
        days: &[NaiveDate],
        cfg: &Settings,
        confirmed: &HashSet<(NaiveDate, String, String)>,
        progress: &dyn Progress,
        mut load: impl FnMut(NaiveDate) -> Result<DayData>,
    ) -> Result<Self> {
        let mut m = Self {
            days: days.to_vec(),
            bars: BTreeMap::new(),
            master: Vec::new(),
            samples: Vec::new(),
            quality: Vec::new(),
        };
        let mut codes: HashMap<String, Code> = HashMap::new();
        let mut known: HashMap<Code, Arc<Instrument>> = HashMap::new();
        let mut intern = |s: String| -> Code {
            codes
                .entry(s)
                .or_insert_with_key(|k| k.as_str().into())
                .clone()
        };
        for (i, day) in days.iter().enumerate() {
            progress.tick("load", Some(i as u64), Some(days.len() as u64))?;
            let data = load(*day)?;
            let mut q = Quality {
                day: day.to_string(),
                version: data.version,
                ..Default::default()
            };
            let mut list = BTreeMap::new();
            match (&data.master, &data.bars) {
                (None, _) => q.error = Some(format!("{day}の銘柄一覧がありません")),
                (_, None) => q.error = Some(format!("{day}の日足がありません")),
                _ => {}
            }
            for (code, v) in data.master.unwrap_or_default() {
                let code = intern(code);
                let slot = known
                    .entry(code.clone())
                    .or_insert_with(|| Arc::new(v.clone()));
                if **slot != v {
                    *slot = Arc::new(v);
                }
                list.insert(code, slot.clone());
            }
            for (code, b) in data.bars.unwrap_or_default() {
                m.bars
                    .entry(intern(code))
                    .or_insert_with(|| vec![Bar::default(); days.len()])[i] = b;
            }
            let mut sample = BTreeMap::new();
            for (code, v) in list.iter().filter(|(c, v)| eligible(c, v, &cfg.markets)) {
                let count = q.markets.entry(v.market.clone()).or_default();
                count.0 += 1;
                q.total += 1;
                let Some(history) = m.bars.get(code) else {
                    q.missing += 1;
                    continue;
                };
                let b = history[i];
                if b.valid() {
                    count.1 += 1;
                    q.valid += 1;
                } else if b.no_trade() {
                    q.idle += 1;
                } else if b.o.is_nan() && !b.idle && b.c.is_nan() && b.factor.is_nan() {
                    q.missing += 1;
                } else {
                    q.abnormal += 1;
                }
                if i + 1 >= HISTORY {
                    if let Some(x) = features(&history[i + 1 - HISTORY..=i]) {
                        if x.1 >= cfg.minimum {
                            sample.insert(code.clone(), x);
                        }
                    }
                }
            }
            if q.error.is_none() {
                q.error = q.check(m.quality.last(), *day, confirmed);
            }
            m.master.push(list);
            m.samples.push(sample);
            m.quality.push(q);
        }
        Ok(m)
    }
    pub fn index(&self, day: NaiveDate) -> Option<usize> {
        self.days.binary_search(&day).ok()
    }
    /// 範囲内の全日が検査に合格していること。
    pub fn require(&self, from: usize, to: usize) -> Result<()> {
        match self.quality[from..=to]
            .iter()
            .find_map(|q| q.error.as_ref())
        {
            Some(e) => Err(Error::fetch("QUALITY", e.clone())),
            None => Ok(()),
        }
    }
    /// 対象銘柄のうち05章の個別条件を満たさないものと理由。
    pub fn exclusions(&self, t: usize, cfg: &Settings) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (code, v) in &self.master[t] {
            if !eligible(code, v, &cfg.markets) || self.samples[t].contains_key(code) {
                continue;
            }
            let bars = self.bars.get(code);
            let window = bars.map(|b| &b[(t + 1).saturating_sub(HISTORY)..=t]);
            let why = match window {
                None => "日足なし",
                Some(w) if w[w.len() - 1].no_trade() => "無約定",
                Some(w) if !w[w.len() - 1].valid() => "日足の欠落・異常",
                Some(w) if w.len() < HISTORY || w.iter().any(|b| !b.valid()) => {
                    "61営業日連続の有効日足なし"
                }
                Some(w) if features(w).is_none() => "特徴量を計算できない",
                Some(_) => "売買代金が基準未満",
            };
            out.insert(code.to_string(), why.into());
        }
        out
    }
}
impl Quality {
    fn check(
        &mut self,
        prev: Option<&Quality>,
        day: NaiveDate,
        confirmed: &HashSet<(NaiveDate, String, String)>,
    ) -> Option<String> {
        if self.total == 0 {
            return Some(format!("{day}の対象銘柄が0件です"));
        }
        let covered = self.valid + self.idle;
        if covered * 100 < self.total * 98 {
            return Some(format!(
                "{day}の日足網羅率が98%未満です（{covered}/{}件）",
                self.total
            ));
        }
        for (market, old) in prev.map(|p| &p.markets).into_iter().flatten() {
            let now = self.markets.get(market).copied().unwrap_or_default();
            let fell = |a: usize, b: usize| b > 0 && a * 10 <= b * 9;
            if (fell(now.0, old.0) || fell(now.1, old.1))
                && !confirmed.contains(&(day, market.clone(), self.version.clone()))
            {
                self.dropped.push(market.clone());
            }
        }
        (!self.dropped.is_empty()).then(|| {
            format!(
                "{day}の市場{}で件数が前営業日から10%以上減りました（入力版 {}）",
                self.dropped.join("・"),
                self.version
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stockrank_domain::Quiet;
    fn day(n: usize, valid: usize, idle: usize, partial: usize) -> DayData {
        let inst = Instrument {
            name: "架空".into(),
            market: "0111".into(),
            sector_code: "3600".into(),
            sector_name: String::new(),
            product: "011".into(),
        };
        let code = |i: usize| format!("{i:04}0");
        let mut bars = Vec::new();
        for i in 0..valid + idle + partial {
            let mut row = ["10", "10", "10", "10", "1", "10", "1"].map(String::from);
            if i >= valid {
                row[..6].fill(String::new());
            }
            if i >= valid + idle {
                row[0] = "10".into();
            }
            bars.push((code(i), Bar::parse(&row)));
        }
        DayData {
            version: "v".into(),
            master: Some((0..n).map(|i| (code(i), inst.clone())).collect()),
            bars: Some(bars),
        }
    }
    fn build(v: Vec<DayData>, ok: &HashSet<(NaiveDate, String, String)>) -> Market {
        let start: NaiveDate = "2026-01-01".parse().unwrap();
        let days: Vec<_> = start.iter_days().take(v.len()).collect();
        let mut it = v.into_iter();
        Market::build(&days, &Settings::default(), ok, &Quiet, |_| {
            Ok(it.next().unwrap())
        })
        .unwrap()
    }
    #[test]
    fn t05_t40_coverage_boundary() {
        let none = HashSet::new();
        for (d, ok) in [
            (day(1000, 979, 0, 0), false),
            (day(1000, 980, 0, 0), true),
            (day(1000, 979, 1, 0), true),
            (day(1000, 979, 0, 1), false),
        ] {
            let m = build(vec![d], &none);
            assert_eq!(m.require(0, 0).is_ok(), ok);
        }
        let m = build(vec![day(1000, 979, 1, 0)], &none);
        assert_eq!((m.quality[0].idle, m.quality[0].missing), (1, 20));
    }
    #[test]
    fn t40_sudden_drop_requires_confirmation_of_that_version() {
        let mut ok = HashSet::new();
        // 母数は同じで有効日足だけが10%減る場合も停止する。
        let run = |ok: &HashSet<_>| build(vec![day(1000, 1000, 0, 0), day(1000, 900, 100, 0)], ok);
        assert!(run(&ok).require(0, 1).is_err());
        let d = "2026-01-02".parse().unwrap();
        ok.insert((d, "0111".into(), "other".into()));
        assert!(run(&ok).require(0, 1).is_err());
        ok.insert((d, "0111".into(), "v".into()));
        assert!(run(&ok).require(0, 1).is_ok());
    }
    #[test]
    fn t04_only_domestic_common_stock() {
        let i = |market: &str, product: &str| Instrument {
            name: "x".into(),
            market: market.into(),
            sector_code: "0000".into(),
            sector_name: String::new(),
            product: product.into(),
        };
        let m = Settings::default().markets;
        assert!(eligible("123A0", &i("0111", "011"), &m));
        assert!(!eligible("123A5", &i("0111", "011"), &m));
        assert!(!eligible("13060", &i("0109", "014"), &m));
        assert!(!eligible("83010", &i("0112", "011"), &m));
        assert!(!eligible("99990", &i("0111", "021"), &m));
        assert!(!eligible("70000", &i("0101", "011"), &m));
    }
}

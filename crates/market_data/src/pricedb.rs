//! 手元の株価DB（SQLite）。株価はDB、銘柄一覧はJPX、祝日は内閣府の公開データを使う。
//!
//! stock_prices(ticker, date, raw_open, raw_high, raw_low, raw_close, raw_volume, split)
//! raw_* は調整前の値、split は当日からの分割比（なければ0）。DBは読み取り専用で開く。
use crate::{
    input::{Collector, DayPart},
    MarketDataSource,
};
use calamine::{Data, Reader, Xlsx};
use chrono::{Datelike, Duration, NaiveDate, Weekday};
use reqwest::{blocking::Client, Url};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Cursor,
    path::{Path, PathBuf},
};
use stockrank_domain::{log, Error, Progress, Result};

const LIST_PAGE: &str = "https://www.jpx.co.jp/markets/statistics-equities/misc/01.html";
const HOLIDAYS: &str = "https://www8.cao.go.jp/chosei/shukujitsu/syukujitsu.csv";
/// 一度に読む暦日数。日付の索引がないため、銘柄ごとにまとめて読む。
const WINDOW: i64 = 120;

/// 5文字コード別の [名称, 市場, 業種, 品目, 業種名]
pub type Listing = BTreeMap<String, [String; 5]>;
struct Row {
    code: usize,
    prices: [Option<f64>; 4],
    volume: Option<f64>,
    split: f64,
}
struct Stock {
    code: String,
    info: [String; 5],
    first: NaiveDate,
    /// 分割の調整が合わない段差より前は使わない。
    usable: NaiveDate,
}
pub struct PriceDb {
    path: PathBuf,
    db: Connection,
    stocks: Vec<Stock>,
    holidays: BTreeSet<NaiveDate>,
    last: NaiveDate,
    checked: Option<NaiveDate>,
    window: Option<(NaiveDate, NaiveDate)>,
    rows: BTreeMap<NaiveDate, Vec<Row>>,
}

fn broken(e: impl std::fmt::Display) -> Error {
    Error::input("PRICE_DB", format!("株価DBを読めません: {e}"))
}
fn response(s: &str) -> Error {
    Error::fetch("RESPONSE", s)
}
fn date(s: &str) -> Result<NaiveDate> {
    crate::input::parse_day(s).ok_or_else(|| broken(format!("日付が不正です（{s}）")))
}
fn download(http: &Client, url: Url) -> Result<Vec<u8>> {
    let host = url.host_str().unwrap_or_default().to_string();
    let get = || {
        http.get(url)
            .send()?
            .error_for_status()?
            .bytes()
            .map(|b| b.to_vec())
    };
    get().map_err(|e| {
        Error::fetch(
            "TRANSIENT",
            format!("{host}から取得できません: {}", e.without_url()),
        )
    })
}
/// 掲載ページから一覧のURLを探す。置き場所の変更に備える。
fn list_url(html: &str) -> Result<Url> {
    html.split("href=\"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .find(|s| s.ends_with("/data_j.xlsx"))
        .and_then(|s| Url::parse(LIST_PAGE).ok()?.join(s).ok())
        .ok_or_else(|| response("JPXの掲載ページに銘柄一覧（data_j.xlsx）が見つかりません"))
}
fn parse_list(raw: Vec<u8>) -> Result<Listing> {
    let mut book = Xlsx::new(Cursor::new(raw))
        .map_err(|e| response(&format!("JPXの銘柄一覧を読めません: {e}")))?;
    let sheet = book
        .worksheet_range_at(0)
        .and_then(std::result::Result::ok)
        .ok_or_else(|| response("JPXの銘柄一覧を読めません"))?;
    listing(sheet.rows())
}
/// 対象3市場の内国普通株だけを残す。
fn listing<'a>(mut rows: impl Iterator<Item = &'a [Data]>) -> Result<Listing> {
    let head: Vec<String> = rows
        .next()
        .unwrap_or_default()
        .iter()
        .map(Data::to_string)
        .collect();
    let find = |name: &str| {
        head.iter()
            .position(|h| h == name)
            .ok_or_else(|| response(&format!("JPXの銘柄一覧に「{name}」の列がありません")))
    };
    let (code, name) = (find("コード")?, find("銘柄名")?);
    let (market, sector) = (find("市場・商品区分")?, find("33業種コード")?);
    let label = find("33業種区分")?;
    let mut out = Listing::new();
    for r in rows {
        let text = |i: usize| r[i].to_string().trim().to_string();
        let market = match text(market).as_str() {
            "プライム（内国株式）" => "0111",
            "スタンダード（内国株式）" => "0112",
            "グロース（内国株式）" => "0113",
            _ => continue,
        };
        // 5文字のコードは優先株など。普通株は4文字＋0
        let c = text(code);
        if c.len() == 4 {
            out.insert(
                c + "0",
                [
                    text(name),
                    market.into(),
                    format!("{:0>4}", text(sector)),
                    "011".into(),
                    text(label),
                ],
            );
        }
    }
    if out.is_empty() {
        return Err(response("JPXの銘柄一覧に対象銘柄がありません"));
    }
    Ok(out)
}
/// 日付だけを読む。祝日名の文字コードには依存しない。
fn parse_holidays(raw: &[u8]) -> Result<BTreeSet<NaiveDate>> {
    let out: BTreeSet<_> = String::from_utf8_lossy(raw)
        .lines()
        .filter_map(|l| NaiveDate::parse_from_str(l.split(',').next()?, "%Y/%m/%d").ok())
        .collect();
    if out.is_empty() {
        return Err(response("祝日の一覧を読めません"));
    }
    Ok(out)
}

impl PriceDb {
    pub fn open(path: &Path) -> Result<Self> {
        // DBの誤りは、通信する前に伝える。
        let db = connect(path)?;
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .user_agent("Mozilla/5.0")
            .build()
            .map_err(|_| Error::fetch("HTTP", "通信の初期化に失敗しました"))?;
        let get = |u: &str| download(&http, Url::parse(u).map_err(|_| response("URLが不正です"))?);
        let holidays = parse_holidays(&get(HOLIDAYS)?)?;
        let page = get(LIST_PAGE)?;
        let list = parse_list(download(&http, list_url(&String::from_utf8_lossy(&page))?)?)?;
        Self::build(path, db, list, holidays)
    }
    /// 銘柄一覧と祝日を渡して開く。通信しない。
    pub fn with(path: &Path, list: Listing, holidays: BTreeSet<NaiveDate>) -> Result<Self> {
        Self::build(path, connect(path)?, list, holidays)
    }
    fn build(
        path: &Path,
        db: Connection,
        list: Listing,
        holidays: BTreeSet<NaiveDate>,
    ) -> Result<Self> {
        let mut stocks = Vec::new();
        let mut absent = Vec::new();
        let mut ends: HashMap<NaiveDate, usize> = HashMap::new();
        {
            let edge = |order: &str| {
                db.prepare(&format!(
                    "SELECT date FROM stock_prices WHERE ticker=? AND raw_close IS NOT NULL ORDER BY date {order} LIMIT 1"
                ))
                .map_err(broken)
            };
            let (mut first, mut last) = (edge("ASC")?, edge("DESC")?);
            for (code, info) in list {
                let day = |q: &mut rusqlite::Statement<'_>| -> Result<Option<NaiveDate>> {
                    let mut r = q.query([&code[..4]]).map_err(broken)?;
                    match r.next().map_err(broken)? {
                        Some(r) => Ok(Some(date(&r.get::<_, String>(0).map_err(broken)?)?)),
                        None => Ok(None),
                    }
                };
                let (Some(a), Some(b)) = (day(&mut first)?, day(&mut last)?) else {
                    absent.push(code);
                    continue;
                };
                *ends.entry(b).or_default() += 1;
                stocks.push(Stock {
                    code,
                    info,
                    first: a,
                    usable: a,
                });
            }
        }
        // 更新途中のDBで一部の銘柄だけの日を使わないよう、最も多い最終日をDBの最終日とする。
        let last = ends
            .into_iter()
            .max_by_key(|(d, n)| (*n, *d))
            .ok_or_else(|| broken("対象銘柄の調整前の株価がありません"))?
            .0;
        if !absent.is_empty() {
            log::warn(
                "price_db",
                json!({"message": format!("株価DBにない{}銘柄を対象から除きました（先頭10件）: {}", absent.len(),
                    absent.iter().take(10).cloned().collect::<Vec<_>>().join(","))}),
            );
        }
        Ok(Self {
            path: path.into(),
            db,
            stocks,
            holidays,
            last,
            checked: None,
            window: None,
            rows: BTreeMap::new(),
        })
    }
    /// 大半の銘柄がそろっている最終日。
    pub fn last(&self) -> NaiveDate {
        self.last
    }
    /// 東証の休業日は土日・祝日・12月31日〜1月3日。
    fn is_business(&self, d: NaiveDate) -> Result<bool> {
        if self.holidays.last().is_none_or(|h| d.year() > h.year()) {
            return Err(Error::fetch(
                "CALENDAR",
                format!("{}年の祝日がまだ公表されていません", d.year()),
            ));
        }
        let year_end = matches!((d.month(), d.day()), (12, 31) | (1, 1..=3));
        // 2020年10月1日はシステム障害で終日売買停止
        let halted = (d.year(), d.month(), d.day()) == (2020, 10, 1);
        Ok(!matches!(d.weekday(), Weekday::Sat | Weekday::Sun)
            && !year_end
            && !halted
            && !self.holidays.contains(&d))
    }
    /// 分割比と同じ大きさの段差が残る銘柄は、その段差より前を使わない。
    /// 1割前後の小さな分割は通常の値動きと区別できず、検出できない。
    fn check_splits(&mut self, from: NaiveDate) -> Result<()> {
        if self.checked.is_some_and(|c| c <= from) {
            return Ok(());
        }
        let mut q = self
            .db
            .prepare(
                "SELECT date,raw_open,raw_close,raw_volume,split FROM stock_prices
                 WHERE ticker=? AND date>=? AND raw_close IS NOT NULL ORDER BY date",
            )
            .map_err(broken)?;
        for s in &mut self.stocks {
            let rows = q
                .query_map(params![&s.code[..4], from.to_string()], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<f64>>(1)?,
                        r.get::<_, f64>(2)?,
                        r.get::<_, Option<f64>>(3)?,
                        r.get::<_, Option<f64>>(4)?.filter(|v| *v > 0.),
                    ))
                })
                .map_err(broken)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(broken)?;
            let ratios: Vec<f64> = rows
                .iter()
                .filter_map(|r| Some(r.4?.ln().abs()))
                .filter(|r| *r > 0.3)
                .collect();
            if ratios.is_empty() {
                continue;
            }
            let mut close: Option<f64> = None;
            let mut split = 1.;
            for (day, open, c, volume, ratio) in rows {
                split *= ratio.unwrap_or(1.);
                let (Some(open), true) = (open.filter(|v| *v > 0.), c > 0. && volume != Some(0.))
                else {
                    continue;
                };
                if let Some(before) = close {
                    let jump = (open * split / before).ln().abs();
                    if jump > 0.3 && ratios.iter().any(|r| (jump - r).abs() < 0.2) {
                        s.usable = s.usable.max(date(&day)?);
                    }
                }
                close = Some(c);
                split = 1.;
            }
        }
        self.checked = Some(from);
        Ok(())
    }
    fn read(&mut self, from: NaiveDate) -> Result<()> {
        let to = from + Duration::days(WINDOW);
        self.rows.clear();
        let mut q = self
            .db
            .prepare(
                "SELECT date,raw_open,raw_high,raw_low,raw_close,raw_volume,split FROM stock_prices
                 WHERE ticker=? AND date BETWEEN ? AND ? AND raw_close IS NOT NULL",
            )
            .map_err(broken)?;
        for (code, s) in self.stocks.iter().enumerate() {
            let mut r = q
                .query(params![&s.code[..4], from.to_string(), to.to_string()])
                .map_err(broken)?;
            while let Some(r) = r.next().map_err(broken)? {
                let get = |i: usize| r.get::<_, Option<f64>>(i).map_err(broken);
                let row = Row {
                    code,
                    prices: [get(1)?, get(2)?, get(3)?, get(4)?],
                    volume: get(5)?,
                    split: get(6)?.filter(|v| *v > 0.).unwrap_or(1.),
                };
                let day = date(&r.get::<_, String>(0).map_err(broken)?)?;
                self.rows.entry(day).or_default().push(row);
            }
        }
        self.window = Some((from, to));
        Ok(())
    }
}
fn connect(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(broken)?;
    db.prepare(
        "SELECT ticker,date,raw_open,raw_high,raw_low,raw_close,raw_volume,split FROM stock_prices",
    )
    .map_err(broken)?;
    Ok(db)
}
/// 始値・高値・安値・終値・出来高・売買代金・調整係数。値が欠けた行は未取得として扱う。
fn bar(r: &Row) -> Option<[String; 7]> {
    let factor = (1. / r.split).to_string();
    if r.volume == Some(0.) {
        let [a, b, c, d, e, f] = [const { String::new() }; 6];
        return Some([a, b, c, d, e, f, factor]);
    }
    let [Some(o), Some(h), Some(l), Some(c)] = r.prices else {
        return None;
    };
    // 呼値の最小単位は0.1円
    let p = [o, h, l, c].map(|v| (v * 10.).round() / 10.);
    let volume = r.volume?.round();
    if p.iter().any(|v| *v <= 0.) {
        return None;
    }
    // 売買代金はDBにないため、四本値の平均×出来高で近似する。
    let value = (p.iter().sum::<f64>() / 4. * volume).round();
    let [o, h, l, c] = p.map(|v| v.to_string());
    Some([o, h, l, c, volume.to_string(), value.to_string(), factor])
}

impl MarketDataSource for PriceDb {
    fn origin(&self) -> String {
        self.path.display().to_string()
    }
    fn calendar(&mut self, from: NaiveDate, to: NaiveDate) -> Result<Vec<DayPart>> {
        self.check_splits(from)?;
        let mut all = Collector::default();
        for d in from.iter_days().take_while(|d| *d <= to) {
            let open = if self.is_business(d)? { "1" } else { "0" };
            all.push("calendar", vec![d.to_string(), open.into()], "calendar")?;
        }
        Ok(all.finish())
    }
    fn day(&mut self, day: NaiveDate, _: &dyn Progress) -> Result<Vec<DayPart>> {
        if day > self.last {
            return Err(Error::fetch(
                "NOT_READY",
                format!(
                    "株価DBは{}までです。{day}分までDBを更新してから再実行してください",
                    self.last
                ),
            ));
        }
        self.check_splits(day)?;
        if self.window.is_none_or(|(a, b)| day < a || day > b) {
            self.read(day)?;
        }
        let rows = self
            .rows
            .get(&day)
            .ok_or_else(|| Error::fetch("NOT_READY", format!("株価DBに{day}の株価がありません")))?;
        let mut all = Collector::default();
        for s in self.stocks.iter().filter(|s| s.first <= day) {
            let mut row = vec![day.to_string(), s.code.clone()];
            row.extend(s.info.iter().cloned());
            all.push("master", row, &s.code)?;
        }
        for r in rows {
            let s = &self.stocks[r.code];
            if let Some(b) = bar(r).filter(|_| day >= s.usable) {
                let mut row = vec![day.to_string(), s.code.clone()];
                row.extend(b);
                all.push("bars", row, &s.code)?;
            }
        }
        Ok(all.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stockrank_domain::Quiet;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }
    fn make(name: &str, rows: &[(&str, &str, f64, f64, f64)]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("stockrank-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE stock_prices(ticker TEXT,date TEXT,raw_open REAL,raw_high REAL,raw_low REAL,raw_close REAL,raw_volume INTEGER,split REAL,PRIMARY KEY(ticker,date))").unwrap();
        for (t, day, p, v, s) in rows {
            db.execute(
                "INSERT INTO stock_prices VALUES(?1,?2,?3,?3,?3,?3,?4,?5)",
                params![t, day, p, v, s],
            )
            .unwrap();
        }
        path
    }
    fn open(path: &Path) -> Result<PriceDb> {
        let info = ["架空", "0111", "0050", "011", "水産"].map(String::from);
        let list = ["10010", "10020", "10030"].map(|c| (c.into(), info.clone()));
        PriceDb::with(path, list.into(), [d("2026-11-23"), d("2027-01-01")].into())
    }
    fn bars(db: &mut PriceDb, day: &str) -> BTreeMap<String, Vec<String>> {
        let parts = db.day(d(day), &Quiet).unwrap();
        let part = parts.into_iter().find(|p| p.kind == "bars");
        part.map(|p| p.rows).unwrap_or_default()
    }

    #[test]
    fn reads_raw_prices_splits_and_days_without_trades() {
        let path = make(
            "raw",
            &[
                ("1001", "2026-12-01", 600.04, 100., 0.),
                ("1001", "2026-12-02", 202., 300., 3.),
                ("1001", "2026-12-03", 202., 0., 0.),
                ("1002", "2026-12-02", 50.5, 10., 0.),
                ("1002", "2026-12-03", 50., 10., 0.),
            ],
        );
        let mut db = open(&path).unwrap();
        assert_eq!(db.last(), d("2026-12-03"));
        let parts = db.day(d("2026-12-01"), &Quiet).unwrap();
        // 上場前の銘柄とDBにない銘柄は一覧に入れない。
        let master = parts.iter().find(|p| p.kind == "master").unwrap();
        assert_eq!(master.rows.keys().collect::<Vec<_>>(), ["10010"]);
        let b = bars(&mut db, "2026-12-01");
        assert_eq!(
            b["10010"],
            ["600", "600", "600", "600", "100", "60000", "1"]
        );
        let b = bars(&mut db, "2026-12-02");
        assert_eq!(
            b["10010"][3..],
            ["202", "300", "60600", "0.3333333333333333"]
        );
        assert_eq!(b["10020"][5], "505");
        let b = bars(&mut db, "2026-12-03");
        assert_eq!(b["10010"], ["", "", "", "", "", "", "1"]);
        let e = db.day(d("2026-12-04"), &Quiet).unwrap_err();
        assert_eq!(e.code, "NOT_READY");
    }
    #[test]
    fn days_before_a_mismatched_split_are_not_used() {
        let path = make(
            "split",
            &[
                ("1001", "2026-12-01", 300., 1., 0.),
                ("1001", "2026-12-02", 100., 1., 0.),
                ("1001", "2026-12-03", 101., 1., 3.),
                ("1001", "2026-12-04", 101., 1., 0.),
            ],
        );
        let mut db = open(&path).unwrap();
        assert!(bars(&mut db, "2026-12-01").is_empty());
        assert!(bars(&mut db, "2026-12-02").is_empty());
        assert_eq!(bars(&mut db, "2026-12-03").len(), 1);
    }
    #[test]
    fn last_day_ignores_a_partly_updated_day() {
        let path = make(
            "last",
            &[
                ("1001", "2026-12-01", 1., 1., 0.),
                ("1002", "2026-12-01", 1., 1., 0.),
                ("1003", "2026-12-02", 1., 1., 0.),
            ],
        );
        assert_eq!(open(&path).unwrap().last(), d("2026-12-01"));
    }
    #[test]
    fn calendar_closes_holidays_and_rejects_unpublished_years() {
        let path = make("cal", &[("1001", "2026-12-01", 1., 1., 0.)]);
        let mut db = open(&path).unwrap();
        for day in [
            "2026-11-23",
            "2026-12-05",
            "2026-12-31",
            "2027-01-02",
            "2020-10-01",
        ] {
            assert!(!db.is_business(d(day)).unwrap(), "{day}");
        }
        assert!(db.is_business(d("2026-12-30")).unwrap());
        let e = db.calendar(d("2027-12-30"), d("2028-01-04")).unwrap_err();
        assert_eq!(e.code, "CALENDAR");
    }
    #[test]
    fn rejects_missing_files_and_other_databases() {
        let path = make("other", &[]);
        assert_eq!(open(&path).err().unwrap().code, "PRICE_DB");
        Connection::open(&path)
            .unwrap()
            .execute_batch("DROP TABLE stock_prices")
            .unwrap();
        assert_eq!(open(&path).err().unwrap().code, "PRICE_DB");
        let none = path.with_extension("none");
        assert_eq!(open(&none).err().unwrap().code, "PRICE_DB");
        assert!(!none.exists());
    }
    #[test]
    fn public_lists_keep_domestic_common_stock() {
        let s = |v: &str| Data::String(v.into());
        let head = [
            "コード",
            "銘柄名",
            "市場・商品区分",
            "33業種コード",
            "33業種区分",
        ]
        .map(s);
        let prime = "プライム（内国株式）";
        let rows = [
            head.to_vec(),
            vec![
                Data::Float(1301.),
                s("架空A"),
                s(prime),
                Data::Float(50.),
                s("水産"),
            ],
            vec![s("25935"), s("優先株"), s(prime), s("3050"), s("食料品")],
            vec![s("1305"), s("投信"), s("ETF・ETN"), s("-"), s("-")],
        ];
        let got = listing(rows.iter().map(Vec::as_slice)).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got["13010"], ["架空A", "0111", "0050", "011", "水産"]);
        assert!(listing(rows[1..].iter().map(Vec::as_slice)).is_err());
        let url = list_url("<a href=\"/x/att/data_j.xlsx\">").unwrap();
        assert_eq!(url.as_str(), "https://www.jpx.co.jp/x/att/data_j.xlsx");
        let days = parse_holidays(b"\x8d\x91,x\r\n2026/1/1,\x8c\xb3\r\n").unwrap();
        assert!(days.contains(&d("2026-01-01")) && days.len() == 1);
    }
}

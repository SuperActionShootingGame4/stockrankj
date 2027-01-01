use crate::App;
use chrono::{Duration, NaiveDate};
use rusqlite::params;
use serde_json::{json, Value as V};
use std::path::{Path, PathBuf};
use stockrank_domain::{time::precise, Calendar, Context, Error, Progress, Result, Settings};
use stockrank_market_data::{
    input::read_dir, jquants::JQuants, pricedb::PriceDb, DayPart, Market, MarketDataSource,
};
use stockrank_store::{sql, Part, Parts};

pub struct Loaded {
    pub market: Market,
    pub master: Parts,
    pub bars: Parts,
}
impl App {
    /// 営業日の範囲を読み込む。日ごとの品質は Market::quality に入る。
    pub fn load(
        &self,
        source: &str,
        cfg: &Settings,
        days: &[NaiveDate],
        master: Parts,
        bars: Parts,
    ) -> Result<Loaded> {
        let ok = self.store.confirmations(source)?;
        let market = Market::build(days, cfg, &ok, self.progress.as_ref(), |d| {
            self.store.day_data(d, master.get(&d), bars.get(&d))
        })?;
        Ok(Loaded {
            market,
            master,
            bars,
        })
    }
    pub fn load_latest(&self, source: &str, cfg: &Settings, days: &[NaiveDate]) -> Result<Loaded> {
        let master = self.store.parts(source, "master", None)?;
        let bars = self.store.parts(source, "bars", None)?;
        self.load(source, cfg, days, master, bars)
    }
    fn check_days(&self, cal: &Calendar, parts: &[DayPart]) -> Result<()> {
        let today = self.now().date_naive();
        for p in parts.iter().filter(|p| p.kind != "calendar") {
            let why = match cal.is_business(p.day) {
                None => "カレンダーがない日",
                Some(false) => "休場日",
                Some(true) if p.day > today => "未来の日",
                _ => continue,
            };
            return Err(Error::input(
                "WRONG_DATE",
                format!("{}は{why}です（{}.csv）", p.day, p.kind),
            ));
        }
        Ok(())
    }
    /// 保存済みの版と今回の入力を合わせて検査する。preview なら登録しない。
    pub fn import_dir(&self, dir: &Path, preview: bool) -> Result<V> {
        self.live_only()?;
        self.check_space()?;
        let source = "csv";
        let f = read_dir(dir)?;
        let tx = self.write()?;
        let known = self.store.imported(source, &f.digest)?;
        let origin = dir.display().to_string();
        let mut id = self
            .store
            .insert_parts(source, &origin, &f.digest, self.now(), &f.parts)?;
        if id.is_none() && !known {
            tx.execute(
                "INSERT INTO imports(source,origin,digest,fetched_at,rows,result) VALUES(?,?,?,?,0,'変更なし')",
                params![source, origin, f.digest, precise(self.now())],
            )
            .map_err(sql)?;
        }
        let cal = self.store.calendar(source)?;
        self.check_days(&cal, &f.parts)?;
        let days: Vec<_> = f
            .parts
            .iter()
            .filter(|p| p.kind != "calendar")
            .map(|p| p.day)
            .collect();
        let quality = match (days.iter().min(), days.iter().max()) {
            (Some(a), Some(b)) => self.quality(source, &cal, *a, *b)?,
            _ => json!([]),
        };
        if preview {
            tx.rollback().map_err(sql)?;
            id = None;
        } else {
            tx.commit().map_err(sql)?;
        }
        let bad: Vec<_> = quality
            .as_array()
            .into_iter()
            .flatten()
            .filter(|q| !q["error"].is_null())
            .cloned()
            .collect();
        let last = quality.as_array().and_then(|a| a.last()).cloned();
        Ok(
            json!({"import_id": id, "changed": id.is_some(), "preview": preview, "counts": f.counts,
            "from": days.iter().min(), "to": days.iter().max(), "days": quality.as_array().map_or(0, Vec::len),
            "last": last, "incomplete": bad}),
        )
    }
    /// 範囲の前営業日も読み、急減判定を含めて検査する。
    fn quality(&self, source: &str, cal: &Calendar, from: NaiveDate, to: NaiveDate) -> Result<V> {
        let all = cal.business();
        let a = all.partition_point(|d| *d < from);
        let b = all.partition_point(|d| *d <= to);
        let start = a.saturating_sub(1);
        let mut l = self.load_latest(source, &self.settings, &all[start..b])?;
        // 初回取込より前の日は検査対象にしない。
        let skip = a - start;
        Ok(json!(l.market.quality.split_off(skip)))
    }
    /// READYのある組だけを名前順に処理する。
    pub fn import_ready(&self, root: &Path) -> Result<Vec<V>> {
        let mut sets: Vec<PathBuf> = std::fs::read_dir(root)
            .or_input("取込先")?
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.join("READY").is_file())
            .collect();
        sets.sort();
        let mut out = Vec::new();
        for (i, s) in sets.iter().enumerate() {
            self.progress
                .tick("import", Some(i as u64), Some(sets.len() as u64))?;
            if !self.store.imported("csv", &read_dir(s)?.digest)? {
                out.push(self.import_dir(s, false)?);
            }
        }
        Ok(out)
    }
    /// 件数の急減を利用者が確認した記録。他の検査は免除しない。
    pub fn confirm_drop(&self, day: &str, market: &str, version: &str, reason: &str) -> Result<V> {
        self.live_only()?;
        let d: NaiveDate = day.parse().or_input("日付")?;
        if reason.trim().is_empty() {
            return Err(Error::input("REASON", "確認理由を入力してください"));
        }
        let source = &self.settings.source;
        let m = self.store.parts(source, "master", None)?;
        let b = self.store.parts(source, "bars", None)?;
        if stockrank_store::day_version(m.get(&d), b.get(&d)) != version {
            return Err(Error::input(
                "VERSION",
                "入力版が更新されています。内容を再確認してください",
            ));
        }
        self.store
            .db
            .execute(
                "INSERT OR IGNORE INTO drop_confirmations(source,day,market,version,reason,at) VALUES(?,?,?,?,?,?)",
                params![source, d.to_string(), market, version, reason, precise(self.now())],
            )
            .map_err(sql)?;
        Ok(json!({"day": day, "market": market, "version": version}))
    }

    // ---- J-Quants ----
    pub fn api(&self) -> Result<JQuants> {
        JQuants::new(self.api_key()?, self.settings.source == "jquants-free")
    }
    pub fn price_db(&self) -> Result<PriceDb> {
        if self.settings.price_db.is_empty() {
            return Err(Error::input(
                "PRICE_DB",
                "「設定」で株価DBのパスを指定してください",
            ));
        }
        PriceDb::open(Path::new(&self.settings.price_db))
    }
    pub fn sync(&self, from: &str, to: &str) -> Result<V> {
        self.live_only()?;
        if self.settings.source == "db" {
            let mut db = self.price_db()?;
            return self.sync_db(&mut db, from, to);
        }
        let free = match self.settings.source.as_str() {
            "jquants-free" => true,
            "jquants-light" => false,
            _ => {
                return Err(Error::input(
                    "SOURCE",
                    "データ源をJ-Quantsか株価DBに設定してください",
                ))
            }
        };
        let (from, to): (NaiveDate, NaiveDate) =
            (from.parse().or_input("日付")?, to.parse().or_input("日付")?);
        let (first, last) = plan_range(self.now().date_naive(), free);
        if from > to || from < first || to > last {
            return Err(Error::input(
                "RANGE",
                format!("取得できる期間は{first}から{last}までです"),
            ));
        }
        let mut api = self.api()?;
        let n = self.fetch(&mut api, from, to, to, self.progress.as_ref())?;
        Ok(json!({"from": from, "to": to, "fetched_days": n}))
    }
    /// 終わりは株価DBの最終日までに切り詰める。
    pub(crate) fn sync_db(&self, db: &mut PriceDb, from: &str, to: &str) -> Result<V> {
        let (from, to): (NaiveDate, NaiveDate) =
            (from.parse().or_input("日付")?, to.parse().or_input("日付")?);
        let to = to.min(db.last());
        if from > to {
            return Err(Error::input(
                "RANGE",
                format!(
                    "開始は終了より前にしてください（株価DBは{}まで）",
                    db.last()
                ),
            ));
        }
        let n = self.fetch(db, from, to, to, self.progress.as_ref())?;
        Ok(json!({"from": from, "to": to, "fetched_days": n}))
    }
    /// 不足日を古い順に取得し、直近5営業日は再照合する。1日ごとに確定するので途中から再開できる。
    pub fn fetch(
        &self,
        api: &mut dyn MarketDataSource,
        from: NaiveDate,
        to: NaiveDate,
        cal_to: NaiveDate,
        p: &dyn Progress,
    ) -> Result<usize> {
        self.check_space()?;
        let source = &self.settings.source;
        let origin = api.origin();
        let save = |parts: &[DayPart]| -> Result<()> {
            let tx = self.write()?;
            self.store
                .insert_parts(source, &origin, "", self.now(), parts)?;
            tx.commit().map_err(sql)
        };
        p.tick("calendar", None, None)?;
        save(&api.calendar(from, cal_to)?)?;
        let cal = self.store.calendar(source)?;
        cal.require(from, to)?;
        let days: Vec<_> = cal
            .business()
            .into_iter()
            .filter(|d| *d >= from && *d <= to)
            .collect();
        let master = self.store.parts(source, "master", None)?;
        let bars = self.store.parts(source, "bars", None)?;
        let recent = self.now().date_naive() - Duration::days(14);
        let check = days
            .iter()
            .rev()
            .take(5)
            .filter(|d| **d >= recent)
            .min()
            .copied();
        let todo: Vec<_> = days
            .into_iter()
            .filter(|d| {
                !master.contains_key(d) || !bars.contains_key(d) || check.is_some_and(|c| *d >= c)
            })
            .collect();
        for (i, d) in todo.iter().enumerate() {
            p.tick("fetch", Some(i as u64), Some(todo.len() as u64))?;
            save(&api.day(*d, p)?)?;
        }
        Ok(todo.len())
    }
    /// 実際に使った版の一覧。暦はT+5まで含める。
    pub(crate) fn used(
        &self,
        source: &str,
        l: &Loaded,
        days: &[NaiveDate],
        cal_to: NaiveDate,
    ) -> Result<Vec<(&'static str, Part)>> {
        let (first, last) = (days[0], days[days.len() - 1]);
        let mut v: Vec<(&str, Part)> = Vec::new();
        let cal = self.store.parts(source, "calendar", None)?;
        v.extend(
            cal.range(first..=cal_to)
                .map(|(_, p)| ("calendar", p.clone())),
        );
        v.extend(
            l.master
                .range(first..=last)
                .map(|(_, p)| ("master", p.clone())),
        );
        v.extend(l.bars.range(first..=last).map(|(_, p)| ("bars", p.clone())));
        Ok(v)
    }
}
/// 契約プランごとの取得可能期間。Freeは12週間前から2年12週間前まで。
pub fn plan_range(today: NaiveDate, free: bool) -> (NaiveDate, NaiveDate) {
    let years = |d: NaiveDate, n: u32| {
        d.checked_sub_months(chrono::Months::new(12 * n))
            .unwrap_or(d)
    };
    if free {
        let last = today - Duration::weeks(12);
        (years(last, 2), last)
    } else {
        (years(today, 5), today)
    }
}
/// 時間をおけば解消し得る失敗だけを再確認の対象にする。
pub fn retryable(e_code: &str) -> bool {
    matches!(
        e_code,
        "NOT_READY"
            | "TRANSIENT"
            | "QUALITY"
            | "HTTP"
            | "RESPONSE"
            | "WRONG_DATE"
            | "PAGE_LOOP"
            | "CALENDAR"
            | "BUSY"
            | "DISK_FULL"
    )
}

use crate::{plan_range, App};
use chrono::NaiveDate;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value as V};
use std::path::Path;
use stockrank_domain::{time::precise, Context, Error, Result};
use stockrank_market_data::events::{read_events, Change, Event};
use stockrank_store::sql;

impl App {
    /// 指定情報は共通、財務情報は株価と同じデータ源内で保存する。
    pub fn import_events(&self, file: &Path, preview: bool) -> Result<V> {
        self.live_only()?;
        self.check_space()?;
        let events = read_events(file)?;
        let n = self.save_events(&events, None, preview)?;
        Ok(
            json!({"preview":preview,"rows":events.len(),"added":n,"duplicates":events.len()-n,
            "source":self.settings.source,"events":self.event_status()?}),
        )
    }

    pub(crate) fn save_events(
        &self,
        events: &[Event],
        api_day: Option<NaiveDate>,
        preview: bool,
    ) -> Result<usize> {
        let now = precise(self.now());
        let tx = self.write()?;
        let mut added = 0;
        {
            let mut save = tx.prepare_cached(
                "INSERT INTO market_events(source,code,kind,reference,published_at,fetched_at,body)
                 VALUES(?,?,?,?,?,?,?) ON CONFLICT(source,code,kind,reference,published_at) DO NOTHING"
            ).map_err(sql)?;
            let mut lookup = tx.prepare_cached(
                "SELECT body FROM market_events WHERE source=? AND code=? AND kind=? AND reference=? AND published_at=?"
            ).map_err(sql)?;
            for e in events {
                let source = if matches!(e.change, Change::Earnings(_)) {
                    &self.settings.source
                } else {
                    "jpx"
                };
                let at = precise(e.published);
                let body = serde_json::to_string(e).or_store("開示")?;
                let n = save
                    .execute(params![
                        source,
                        e.code,
                        e.kind(),
                        e.reference,
                        at,
                        now,
                        body
                    ])
                    .map_err(sql)?;
                if n == 0 {
                    let old: String = lookup
                        .query_row(params![source, e.code, e.kind(), e.reference, at], |r| {
                            r.get(0)
                        })
                        .map_err(sql)?;
                    let old: Event = serde_json::from_str(&old).or_store("開示")?;
                    if old.change != e.change {
                        return Err(Error::input("EVENT_CONFLICT",
                            format!("{} {} の同じ発表に異なる値があります。訂正は別の公表時刻で追加してください", e.code, e.reference)));
                    }
                }
                added += n;
            }
        }
        if let Some(day) = api_day {
            tx.execute(
                "INSERT OR REPLACE INTO financial_fetches VALUES(?,?,?,?)",
                params![self.settings.source, day.to_string(), now, events.len()],
            )
            .map_err(sql)?;
        }
        if preview { tx.rollback() } else { tx.commit() }.map_err(sql)?;
        Ok(added)
    }

    pub fn event_status(&self) -> Result<V> {
        let mut result = json!({});
        for (kind, source) in [("alerts", "jpx"), ("financials", &self.settings.source)] {
            result[kind] = self.store.db.query_row(
                "SELECT count(*),min(published_at),max(published_at),max(fetched_at) FROM market_events WHERE source=?",
                [source], |r| Ok(json!({"count":r.get::<_,u64>(0)?, "first":r.get::<_,Option<String>>(1)?,
                    "last":r.get::<_,Option<String>>(2)?, "fetched":r.get::<_,Option<String>>(3)?}))
            ).map_err(sql)?;
        }
        Ok(result)
    }

    /// 土日等の開示を見落とさないよう暦日単位。中止後は完了済みの日から再開する。
    pub fn sync_financials(&self, from: &str, to: &str, refresh: bool) -> Result<V> {
        self.live_only()?;
        let source = &self.settings.source;
        if matches!(source.as_str(), "csv" | "db") {
            return Err(Error::input(
                "SOURCE",
                "財務情報の取得にはJ-Quantsを選択してください",
            ));
        }
        let (from, to): (NaiveDate, NaiveDate) =
            (from.parse().or_input("日付")?, to.parse().or_input("日付")?);
        let (first, last) = plan_range(self.now().date_naive(), source == "jquants-free");
        if from > to || from < first || to > last {
            return Err(Error::input(
                "RANGE",
                format!("取得できる期間は{first}から{last}までです"),
            ));
        }
        self.check_space()?;
        let mut api = self.api()?;
        let mut fetched = 0;
        let mut added = 0;
        let p = self.progress.as_ref();
        for (i, day) in from.iter_days().take_while(|d| *d <= to).enumerate() {
            p.tick(
                "financials",
                Some(i as u64),
                Some((to - from).num_days() as u64 + 1),
            )?;
            let seen = self
                .store
                .db
                .query_row(
                    "SELECT 1 FROM financial_fetches WHERE source=? AND day=?",
                    params![source, day.to_string()],
                    |_| Ok(()),
                )
                .optional()
                .map_err(sql)?
                .is_some();
            if !refresh && seen && day < last {
                continue;
            }
            let events = api.financials(day, p)?;
            added += self.save_events(&events, Some(day), false)?;
            fetched += 1;
        }
        Ok(
            json!({"from":from,"to":to,"fetched_days":fetched,"added":added,"events":self.event_status()?}),
        )
    }
}

use std::collections::{BTreeMap, BTreeSet, HashMap};
use stockrank_domain::{
    sha256,
    time::{parse_stamp, Stamp},
    PRICE_FEATURES,
};
use stockrank_market_data::{events::Period, Market, MarketDataSource};

/// 各基準日に分かっていた指定と、その日に有効な開示サイン。
#[derive(Default)]
pub(crate) struct DayEvents {
    pub review: BTreeMap<String, String>,
    pub arranged: BTreeSet<String>,
    pub signals: HashMap<String, [f64; 4]>,
    pub last_alert: Option<Stamp>,
    pub last_financial: Option<Stamp>,
    pub reconstructed: bool,
}

impl DayEvents {
    pub fn summary(&self) -> V {
        json!({"last_alert":self.last_alert,"last_financial":self.last_financial,
            "review":self.review.len(),"arranged":self.arranged.len(),
            "signals": self.signals.len(), "reconstructed": self.reconstructed})
    }
}

pub(crate) struct EventBook {
    pub days: Vec<DayEvents>,
    pub digest: String,
}

/// 同一公表時刻・同一決算期に異なる数値があるとき、開示番号で先後を決めない。
#[derive(Default)]
struct Release {
    actual: BTreeSet<u64>,
    annual: bool,
    guidance: BTreeSet<u64>,
    first: usize,
}
fn unique(values: &BTreeSet<u64>) -> Option<f64> {
    (values.len() == 1).then(|| f64::from_bits(*values.first().unwrap()))
}

impl App {
    pub(crate) fn event_book(
        &self,
        cutoffs: &[Stamp],
        financials: bool,
        reconstruct: bool,
        received_by: Option<Stamp>,
    ) -> Result<EventBook> {
        let mut q = self.store.db.prepare(
            "SELECT fetched_at,body FROM market_events WHERE (source='jpx' OR (source=?1 AND ?2))
             AND published_at<=?3 ORDER BY published_at,code,kind,reference"
        ).map_err(sql)?;
        let until = cutoffs
            .last()
            .copied()
            .ok_or_else(|| Error::calc("HISTORY", "基準日がありません"))?;
        let rows = q
            .query_map(
                params![self.settings.source, financials, precise(until)],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .map_err(sql)?;
        let mut raw = String::new();
        let mut entries = Vec::new();
        for row in rows {
            let (received, body) = row.map_err(sql)?;
            let at = parse_stamp(&received)?;
            if (!reconstruct && at > until) || received_by.is_some_and(|end| at > end) {
                continue;
            }
            raw.push_str(&received);
            raw.push_str(&body);
            raw.push('\n');
            let e: Event = serde_json::from_str(&body).or_store("開示情報")?;
            entries.push((at, e));
        }
        let mut book = EventBook::prepare(cutoffs, entries, reconstruct);
        book.digest = sha256(raw.as_bytes());
        Ok(book)
    }
}

impl EventBook {
    pub fn annotate(&self, market: &mut Market, offset: usize) {
        for (samples, day) in market.samples.iter_mut().zip(&self.days[offset..]) {
            for (code, signal) in &day.signals {
                if let Some((x, _)) = samples.get_mut(code.as_str()) {
                    x[PRICE_FEATURES..].copy_from_slice(signal);
                }
            }
        }
    }

    fn prepare(cutoffs: &[Stamp], entries: Vec<(Stamp, Event)>, reconstruct: bool) -> Self {
        let mut days: Vec<DayEvents> = (0..cutoffs.len()).map(|_| DayEvents::default()).collect();
        let mut alerts = BTreeMap::<usize, Vec<Event>>::new();
        let mut releases = BTreeMap::<(usize, Stamp, String, Period), Release>::new();
        for (received, e) in entries {
            let published = e.published;
            let known = if reconstruct {
                published
            } else {
                published.max(received)
            };
            let i = cutoffs.partition_point(|t| *t < known);
            let Some(day) = days.get_mut(i) else { continue };
            day.reconstructed |= received > cutoffs[i];
            if let Change::Earnings(f) = e.change {
                day.last_financial = day.last_financial.max(Some(published));
                let first = cutoffs.partition_point(|t| *t < published);
                let r = releases
                    .entry((i, published, e.code.clone(), f.year))
                    .or_default();
                r.first = first;
                if let Some(v) = f.actual {
                    r.actual.insert(v.to_bits());
                    r.annual |= f.annual;
                }
                if let Some(v) = f.guidance {
                    r.guidance.insert(v.to_bits());
                }
                if let Some((period, v)) = f.next {
                    let r = releases.entry((i, published, e.code, period)).or_default();
                    r.first = first;
                    r.guidance.insert(v.to_bits());
                }
            } else {
                day.last_alert = day.last_alert.max(Some(published));
                alerts.entry(i).or_default().push(e);
            }
        }
        // 指定は同一銘柄の別事由ごとに管理し、解除が先に届いても旧版を復活させない。
        let mut active = BTreeMap::<(String, &str, String), Event>::new();
        let mut last_alert = None;
        let mut last_financial = None;
        let mut retro = false;
        for (i, day) in days.iter_mut().enumerate() {
            last_alert = last_alert.max(day.last_alert);
            last_financial = last_financial.max(day.last_financial);
            retro |= day.reconstructed;
            day.last_alert = last_alert;
            day.last_financial = last_financial;
            day.reconstructed = retro;
            for e in alerts.remove(&i).unwrap_or_default() {
                let k = (e.code.clone(), e.kind(), e.reference.clone());
                if active.get(&k).is_none_or(|old| old.published < e.published) {
                    active.insert(k, e);
                }
            }
            for e in active.values() {
                match e.change {
                    Change::Arranged(true) => {
                        day.arranged.insert(e.code.clone());
                    }
                    Change::Review(true) => {
                        day.review.insert(
                            e.code.clone(),
                            format!(
                                "監理銘柄（{} 登録分・{}）",
                                e.published.date_naive(),
                                e.origin
                            ),
                        );
                    }
                    _ => {}
                }
            }
        }
        // 年度の始期・終期の両方を照合。初回予想を修正として数えない。
        let mut prior = HashMap::<(String, Period), (Stamp, Option<f64>)>::new();
        for ((i, published, code, period), r) in releases {
            let key = (code.clone(), period);
            let before = prior.get(&key).copied();
            if before.is_some_and(|(prev, _)| prev >= published) {
                continue;
            }
            let prior_value = before.and_then(|(_, v)| v);
            let guidance = unique(&r.guidance);
            if !r.guidance.is_empty() {
                prior.insert(key, (published, guidance));
            }
            let surprise = unique(&r.actual)
                .zip(prior_value)
                .filter(|_| r.annual)
                .map(|(a, b)| {
                    let scale = a.abs().max(b.abs()).max(1.);
                    a / scale - b / scale
                });
            let revision = guidance.zip(prior_value).filter(|(a, b)| a != b);
            if r.actual.is_empty() && revision.is_none() {
                continue;
            }
            // 公表直後の5営業日のみ。後日取り込んだ古い決算は新着としない。
            for day in days.iter_mut().take(r.first + 5).skip(i) {
                let x = day.signals.entry(code.clone()).or_default();
                if !r.actual.is_empty() {
                    x[0] = 1.;
                    x[1] = surprise.unwrap_or_default();
                }
                if let Some((new, old)) = revision {
                    x[2] = f64::from(new > old);
                    x[3] = f64::from(new < old);
                }
            }
        }
        Self {
            days,
            digest: String::new(),
        }
    }
}

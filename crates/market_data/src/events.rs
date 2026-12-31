//! 指定履歴と財務開示の入力。発表と解除は別々の時点の情報として扱う。
use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};
use stockrank_domain::{
    time::{at, hm, parse_stamp, Stamp},
    Context, Error, Result,
};

pub type Period = (NaiveDate, NaiveDate);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Financial {
    pub year: Period,
    pub annual: bool,
    pub actual: Option<f64>,
    pub guidance: Option<f64>,
    pub next: Option<(Period, f64)>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Change {
    Review(bool),
    Arranged(bool),
    Earnings(Financial),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub code: String,
    pub published: Stamp,
    pub reference: String,
    pub origin: String,
    pub change: Change,
}
impl Event {
    pub fn kind(&self) -> &'static str {
        match self.change {
            Change::Review(_) => "review",
            Change::Arranged(_) => "arranged",
            Change::Earnings(_) => "earnings",
        }
    }
    fn validate(self) -> Result<Self> {
        if self.code.len() != 5
            || !self
                .code
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return Err(bad("Codeは5文字の英大文字・数字です"));
        }
        if [&self.origin, &self.reference]
            .iter()
            .any(|s| s.trim().is_empty() || s.len() > 1024 || s.chars().any(char::is_control))
        {
            return Err(bad("出典と識別子が必要です"));
        }
        Ok(self)
    }
}

fn bad(message: &str) -> Error {
    Error::input("EVENT", message)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct AlertRow {
    code: String,
    published_at: String,
    kind: String,
    active: String,
    reference: String,
    source: String,
}

fn next_midnight(day: NaiveDate) -> Result<Stamp> {
    Ok(at(
        day.succ_opt().ok_or_else(|| bad("指定日が不正です"))?,
        hm(0, 0),
    ))
}
impl AlertRow {
    fn convert(self) -> Result<Event> {
        let published = match self.published_at.parse::<NaiveDate>() {
            Ok(d) => next_midnight(d)?,
            Err(_) => parse_stamp(&self.published_at)?,
        };
        let active = match self.active.as_str() {
            "1" => true,
            "0" => false,
            _ => return Err(bad("Activeは指定1または解除0です")),
        };
        let change = match self.kind.as_str() {
            "review" => Change::Review(active),
            "arranged" => Change::Arranged(active),
            _ => return Err(bad("Kindは監理reviewまたは整理arrangedです")),
        };
        Event {
            code: self.code,
            published,
            reference: self.reference,
            origin: self.source,
            change,
        }
        .validate()
    }
}

/// J-Quants V2の列名をそのまま使う。空欄は未記載であってゼロではない。
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct FinancialRow {
    code: String,
    disc_date: NaiveDate,
    disc_time: String,
    disc_no: String,
    cur_per_type: String,
    #[serde(rename = "CurFYSt")]
    start: String,
    #[serde(rename = "CurFYEn")]
    end: String,
    #[serde(rename = "OP")]
    actual: String,
    #[serde(rename = "FOP")]
    guidance: String,
    #[serde(rename = "NxtFYSt")]
    next_start: String,
    #[serde(rename = "NxtFYEn")]
    next_end: String,
    #[serde(rename = "NxFOP")]
    next: String,
}
impl FinancialRow {
    fn convert(self, origin: &str) -> Result<Option<Event>> {
        let number = |s: &str| -> Result<Option<f64>> {
            if s.is_empty() {
                return Ok(None);
            }
            s.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .map(Some)
                .ok_or_else(|| bad("営業利益の数値が不正です"))
        };
        let period = |a: &str, b: &str| -> Result<Period> {
            let pair: Period = (
                a.parse().or_input("年度開始日")?,
                b.parse().or_input("年度終了日")?,
            );
            if pair.0 >= pair.1 {
                return Err(bad("年度の開始日と終了日が不正です"));
            }
            Ok(pair)
        };
        let actual = number(&self.actual)?;
        let guidance = number(&self.guidance)?;
        let next = number(&self.next)?;
        if actual.is_none() && guidance.is_none() && next.is_none() {
            return Ok(None);
        }
        let next = next
            .map(|v| period(&self.next_start, &self.next_end).map(|p| (p, v)))
            .transpose()?;
        let year = period(&self.start, &self.end)?;
        if next.is_some_and(|(p, _)| p.0 <= year.1) {
            return Err(bad("翌年度と当年度が重複しています"));
        }
        let published = if self.disc_time.is_empty() {
            next_midnight(self.disc_date)?
        } else {
            at(
                self.disc_date,
                self.disc_time.parse::<NaiveTime>().or_input("開示時刻")?,
            )
        };
        let event = Event {
            code: self.code,
            published,
            reference: self.disc_no,
            origin: origin.into(),
            change: Change::Earnings(Financial {
                year,
                annual: self.cur_per_type == "FY",
                actual,
                guidance,
                next,
            }),
        };
        event.validate().map(Some)
    }
}

/// JPXの指定履歴、または財務サマリー。余分な財務列は読み飛ばす。
pub fn read_events(path: &Path) -> Result<Vec<Event>> {
    let mut csv = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_path(path)
        .or_input("追加情報CSV")?;
    let headers = csv.headers().or_input("列名")?.clone();
    if headers.iter().collect::<HashSet<_>>().len() != headers.len() {
        return Err(bad("列名が重複しています"));
    }
    let alerts = headers.iter().any(|s| s == "PublishedAt");
    let mut events = Vec::new();
    for (i, row) in csv.records().enumerate() {
        let row = row.or_input("追加情報CSV")?;
        let parse = || {
            if alerts {
                row.deserialize::<AlertRow>(Some(&headers))
                    .or_input("指定履歴")?
                    .convert()
                    .map(Some)
            } else {
                row.deserialize::<FinancialRow>(Some(&headers))
                    .or_input("決算・業績予想")?
                    .convert("財務CSV")
            }
        };
        if let Some(e) = parse().map_err(|e| bad(&format!("{}行目　{}", i + 2, e.message)))? {
            events.push(e);
        }
    }
    if events.is_empty() {
        return Err(bad("指定または有効な営業利益の行がありません"));
    }
    Ok(events)
}

pub(crate) fn from_api(rows: Vec<serde_json::Value>, day: NaiveDate) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    for row in rows {
        let f: FinancialRow = serde_json::from_value(row)
            .map_err(|e| Error::fetch("RESPONSE", format!("財務情報の形式が不正です（{e}）")))?;
        if f.disc_date != day {
            return Err(Error::fetch(
                "WRONG_DATE",
                "財務情報の開示日が要求日と一致しません",
            ));
        }
        if let Some(e) = f.convert("J-Quants API V2 /fins/summary")? {
            events.push(e);
        }
    }
    Ok(events)
}

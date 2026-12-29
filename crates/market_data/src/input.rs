use chrono::NaiveDate;
use std::{collections::BTreeMap, fs, path::Path};
use stockrank_domain::{sha256, Context, Error, Result};

pub const KINDS: [(&str, &str); 3] = [
    ("calendar", "Date,HolDiv"),
    ("master", "Date,Code,CoName,Mkt,S33,ProdCat"),
    ("bars", "Date,Code,O,H,L,C,Vo,Va,AdjFactor"),
];
/// 種別・日付ごとの全行。行は銘柄コード（カレンダーは空文字）をキーにする。
#[derive(Clone, Debug, PartialEq)]
pub struct DayPart {
    pub kind: &'static str,
    pub day: NaiveDate,
    pub rows: BTreeMap<String, Vec<String>>,
}
impl DayPart {
    pub fn digest(&self) -> String {
        let mut raw = String::new();
        for (k, v) in &self.rows {
            raw += k;
            for x in v {
                raw.push('\x1f');
                raw += x;
            }
            raw.push('\n');
        }
        sha256(raw.as_bytes())
    }
}

pub fn parse_day(s: &str) -> Option<NaiveDate> {
    (s.len() == 10)
        .then(|| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .flatten()
}
fn decimal(s: &str) -> bool {
    let body = s.strip_prefix('-').unwrap_or(s);
    let (a, b) = body.split_once('.').unwrap_or((body, "0"));
    let digits = |v: &str| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit());
    digits(a) && digits(b)
}

/// 行を検査しながら日付ごとにまとめる。完全一致の重複は1行にする。
#[derive(Default)]
pub struct Collector(BTreeMap<(&'static str, NaiveDate), BTreeMap<String, Vec<String>>>);
impl Collector {
    pub fn push(&mut self, kind: &'static str, row: Vec<String>, at: &str) -> Result<()> {
        let bad = |s: &str| Err(Error::input("ROW", format!("{at}: {s}")));
        let Some(day) = parse_day(&row[0]) else {
            return bad("日付はYYYY-MM-DDで指定してください");
        };
        let (code, values) = if kind == "calendar" {
            if !matches!(row[1].as_str(), "0" | "1" | "2" | "3") {
                return bad("HolDivが不正です");
            }
            (String::new(), row[1..].to_vec())
        } else {
            let c = &row[1];
            if c.len() != 5
                || !c
                    .bytes()
                    .all(|v| v.is_ascii_uppercase() || v.is_ascii_digit())
            {
                return bad("Codeは5文字の英数字です");
            }
            (c.clone(), row[2..].to_vec())
        };
        if kind == "master"
            && (values[0].trim().is_empty() || values[1..4].iter().any(String::is_empty))
        {
            return bad("銘柄名または区分が空です");
        }
        if kind == "bars" {
            if let Some(v) = values.iter().find(|v| !v.is_empty() && !decimal(v)) {
                return bad(&format!("数値が不正です（{v}）"));
            }
        }
        let rows = self.0.entry((kind, day)).or_default();
        match rows.get(&code) {
            Some(old) if *old != values => bad("内容の異なる重複行があります"),
            Some(_) => Ok(()),
            None => {
                rows.insert(code, values);
                Ok(())
            }
        }
    }
    pub fn finish(self) -> Vec<DayPart> {
        self.0
            .into_iter()
            .map(|((kind, day), rows)| DayPart { kind, day, rows })
            .collect()
    }
}

pub struct Files {
    pub digest: String,
    pub counts: BTreeMap<&'static str, usize>,
    pub parts: Vec<DayPart>,
}
fn load(dir: &Path) -> Result<Vec<Vec<u8>>> {
    KINDS
        .iter()
        .map(|(k, _)| fs::read(dir.join(format!("{k}.csv"))).or_input(&format!("{k}.csv")))
        .collect()
}
fn digest(files: &[Vec<u8>]) -> String {
    let each: Vec<_> = files.iter().map(|f| sha256(f)).collect();
    sha256(each.join(":").as_bytes())
}
/// 3つのCSVを読む。処理中に内容が変わった組は採用しない。
pub fn read_dir(dir: &Path) -> Result<Files> {
    let files = load(dir)?;
    let mut all = Collector::default();
    let mut counts = BTreeMap::new();
    for ((kind, header), raw) in KINDS.into_iter().zip(&files) {
        let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
        let mut reader = csv::Reader::from_reader(raw);
        let names = reader.headers().or_input(&format!("{kind}.csv"))?.clone();
        let find = |s: &str| names.iter().position(|h| h == s);
        let mut index = Vec::new();
        for s in header.split(',') {
            index.push(find(s).ok_or_else(|| {
                Error::input("HEADER", format!("{kind}.csvに必須列{s}がありません"))
            })?);
        }
        let label = find("S33Nm").filter(|_| kind == "master");
        for r in reader.records() {
            let r = r.or_input(&format!("{kind}.csv"))?;
            let line = r.position().map_or(0, |p| p.line());
            let mut row: Vec<String> = index.iter().map(|&i| r[i].to_string()).collect();
            if kind == "master" {
                row.push(label.map_or(String::new(), |i| r[i].to_string()));
            }
            all.push(kind, row, &format!("{kind}.csv {line}行目"))?;
            *counts.entry(kind).or_default() += 1;
        }
    }
    if digest(&load(dir)?) != digest(&files) {
        return Err(Error::input("CHANGED", "取込中にCSVが変更されました"));
    }
    Ok(Files {
        digest: digest(&files),
        counts,
        parts: all.finish(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_bad_rows_and_keeps_alphanumeric_codes() {
        let mut c = Collector::default();
        let row = |s: &str| s.split(',').map(String::from).collect::<Vec<_>>();
        c.push("bars", row("2026-12-11,123A0,1,2,1,2,3,4,1"), "a")
            .unwrap();
        c.push("bars", row("2026-12-11,123A0,1,2,1,2,3,4,1"), "a")
            .unwrap();
        for bad in [
            "2026-12-11,123A0,1,2,1,2,3,5,1",
            "2026-12-11,123a0,1,2,1,2,3,4,1",
            "2026-1-11,123A0,1,2,1,2,3,4,1",
            "2026-12-11,223A0,1e3,2,1,2,3,4,1",
            "2026-12-11,223A0,NaN,2,1,2,3,4,1",
        ] {
            assert!(c.push("bars", row(bad), "a").is_err(), "{bad}");
        }
        let parts = c.finish();
        assert_eq!(parts.len(), 1);
        assert!(parts[0].rows.contains_key("123A0"));
    }
}

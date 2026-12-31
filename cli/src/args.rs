use std::{collections::BTreeMap, path::PathBuf};
use stockrank_domain::{Error, Result};

/// 値を取るオプション。ここにない名前は入力不備として拒否する。
const VALUES: &[&str] = &[
    "lines",
    "demo-dir",
    "dir",
    "from",
    "to",
    "top",
    "fee",
    "min-volatility",
    "max-volatility",
    "ranking",
    "financials",
    "train-days",
    "capital",
    "lot",
    "daily-bp",
    "select-until",
    "run-id",
    "selection",
    "kind",
    "code",
    "id",
    "output",
    "input",
    "slot",
    "expected-digest",
    "set",
    "day",
    "open",
    "close",
    "market",
    "version",
    "reason",
    "model",
    "sector",
    "receipt",
    "service",
    "days",
    "codes",
    "last",
];
const FLAGS: &[&str] = &[
    "refresh",
    "allow-duplicates",
    "compare",
    "reconstruct-events",
    "plan-only",
    "paper-only",
    "problems",
    "demo",
    "json",
    "preview",
    "scheduled",
    "retry-pending",
    "reissue",
    "overwrite",
    "queue",
    "on",
    "off",
    "clients",
    "help",
];
#[derive(Default, Debug)]
pub struct Args {
    pub words: Vec<String>,
    pub values: BTreeMap<String, String>,
    flags: Vec<String>,
}
impl Args {
    pub fn parse(list: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut a = Self::default();
        let mut it = list.into_iter();
        while let Some(s) = it.next() {
            let Some(name) = s.strip_prefix("--") else {
                a.words.push(s);
                continue;
            };
            if FLAGS.contains(&name) {
                a.flags.push(name.into());
            } else if VALUES.contains(&name) {
                let v = it
                    .next()
                    .ok_or_else(|| Error::input("ARGS", format!("--{name}の値がありません")))?;
                if a.values.insert(name.into(), v).is_some() {
                    return Err(Error::input("ARGS", format!("--{name}が重複しています")));
                }
            } else {
                return Err(Error::input(
                    "ARGS",
                    format!("不明なオプションです: --{name}"),
                ));
            }
        }
        Ok(a)
    }
    pub fn has(&self, n: &str) -> bool {
        self.flags.iter().any(|f| f == n)
    }
    pub fn get(&self, n: &str) -> Option<&str> {
        self.values.get(n).map(String::as_str)
    }
    pub fn need(&self, n: &str) -> Result<&str> {
        self.get(n)
            .ok_or_else(|| Error::input("ARGS", format!("--{n}が必要です")))
    }
    pub fn number<T: std::str::FromStr>(&self, n: &str) -> Result<Option<T>> {
        self.get(n)
            .map(|v| {
                v.parse()
                    .map_err(|_| Error::input("ARGS", format!("--{n}の値が不正です: {v}")))
            })
            .transpose()
    }
    pub fn path(&self, n: &str) -> Result<PathBuf> {
        std::path::absolute(self.need(n)?).map_err(|e| Error::input("ARGS", e.to_string()))
    }
}

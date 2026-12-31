//! J-Quants API V2。x-api-key は起点のホストにだけ送る（リダイレクトは追わない）。
use crate::{
    input::{Collector, DayPart},
    MarketDataSource,
};
use chrono::NaiveDate;
use reqwest::{blocking::Client, redirect::Policy, StatusCode};
use serde_json::{json, Value as V};
use std::{
    collections::HashSet,
    io::Read,
    time::{Duration, Instant},
};
use stockrank_domain::{log, Error, Progress, Result};

pub const BASE: &str = "https://api.jquants.com/v2";

pub struct JQuants {
    base: String,
    key: String,
    http: Client,
    /// 呼出上限（Free 5回/分、Light 60回/分）を守る最小間隔
    interval: Duration,
    last: Option<Instant>,
    waits: [Duration; 3],
}
impl JQuants {
    pub fn new(key: String, free: bool) -> Result<Self> {
        let ms = if free { 12_500 } else { 1_050 };
        Self::with(
            BASE,
            key,
            Duration::from_millis(ms),
            [5, 15, 45].map(Duration::from_secs),
        )
    }
    pub fn with(base: &str, key: String, interval: Duration, waits: [Duration; 3]) -> Result<Self> {
        log::secret(&key);
        let http = Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(Policy::none())
            .build()
            .map_err(|_| Error::fetch("HTTP", "通信の初期化に失敗しました"))?;
        Ok(Self {
            base: base.into(),
            key,
            http,
            interval,
            last: None,
            waits,
        })
    }
    fn request(&mut self, path: &str, query: &[(&str, &str)], p: &dyn Progress) -> Result<V> {
        let mut attempt = 0;
        loop {
            if let Some(t) = self.last {
                wait(self.interval.saturating_sub(t.elapsed()), p)?;
            }
            let began = Instant::now();
            self.last = Some(began);
            let sent = self
                .http
                .get(format!("{}{path}", self.base))
                .query(query)
                .header("x-api-key", &self.key)
                .send();
            // エラーの詳細にはURLが含まれ得るため、分類だけを伝える。
            let (reason, pause) = match sent {
                Ok(r) if r.status() == StatusCode::OK => {
                    let body = r.json::<V>();
                    let mut f = record(path, query, attempt, began);
                    f["status"] = json!(200);
                    return match body {
                        Ok(v) => {
                            f["rows"] = json!(v["data"].as_array().map(Vec::len));
                            f["more"] =
                                json!(v["pagination_key"].as_str().is_some_and(|k| !k.is_empty()));
                            log::info("http", f);
                            Ok(v)
                        }
                        Err(e) => {
                            f["message"] = json!(e.without_url().to_string());
                            log::error("http", f);
                            Err(Error::fetch(
                                "RESPONSE",
                                format!("{path}: 応答を読めません"),
                            ))
                        }
                    };
                }
                Ok(r) => {
                    let s = r.status();
                    let after = r
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()?.parse().ok())
                        .map(Duration::from_secs);
                    let detail = reason_of(r);
                    let mut f = record(path, query, attempt, began);
                    f["status"] = json!(s.as_u16());
                    f["message"] = json!(detail);
                    f["retry_after"] = json!(after.map(|d| d.as_secs()));
                    log::warn("http", f);
                    let detail = if detail.is_empty() {
                        detail
                    } else {
                        format!("（{detail}）")
                    };
                    if matches!(s.as_u16(), 401 | 403) {
                        return Err(Error::fetch(
                            "AUTH",
                            format!(
                                "認証に失敗しました（{s}）。APIキーと契約プランを確認してください{detail}"
                            ),
                        ));
                    }
                    if s != StatusCode::TOO_MANY_REQUESTS && !s.is_server_error() {
                        return Err(Error::fetch("HTTP", format!("{path}: 応答 {s}{detail}")));
                    }
                    (s.to_string(), after)
                }
                Err(e) => {
                    let reason = if e.is_timeout() {
                        "時間切れ"
                    } else {
                        "接続失敗"
                    };
                    let e = e.without_url();
                    let mut f = record(path, query, attempt, began);
                    f["message"] = json!(reason);
                    f["detail"] = json!(causes(&e));
                    log::warn("http", f);
                    (reason.into(), None)
                }
            };
            if attempt == self.waits.len() {
                return Err(Error::fetch("TRANSIENT", format!("{path}: {reason}")));
            }
            wait(pause.unwrap_or(self.waits[attempt]), p)?;
            attempt += 1;
        }
    }
    fn all(&mut self, path: &str, query: &[(&str, &str)], p: &dyn Progress) -> Result<Vec<V>> {
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        let mut key: Option<String> = None;
        loop {
            let mut q = query.to_vec();
            if let Some(k) = &key {
                q.push(("pagination_key", k));
            }
            let body = self.request(path, &q, p)?;
            let data = body["data"]
                .as_array()
                .ok_or_else(|| Error::fetch("RESPONSE", format!("{path}: dataがありません")))?;
            rows.extend(data.iter().cloned());
            match body.get("pagination_key").and_then(V::as_str) {
                None | Some("") => return Ok(rows),
                Some(k) if !seen.insert(k.to_string()) => {
                    return Err(Error::fetch(
                        "PAGE_LOOP",
                        format!("{path}: ページキーが循環しています"),
                    ))
                }
                Some(k) => key = Some(k.into()),
            }
        }
    }
}
/// 通信1回分の記録。ページキーは値を残さず、続きの要求かどうかだけを示す。
fn record(path: &str, query: &[(&str, &str)], attempt: usize, began: Instant) -> V {
    let mut q = serde_json::Map::new();
    for (k, v) in query {
        q.insert(
            (*k).into(),
            if *k == "pagination_key" {
                json!(true)
            } else {
                json!(v)
            },
        );
    }
    json!({"path": path, "query": q, "attempt": attempt + 1, "ms": began.elapsed().as_millis() as u64})
}
/// 提供元が返したエラーの説明。長さを制限し、キーを伏せる。
fn reason_of(r: reqwest::blocking::Response) -> String {
    let mut raw = Vec::new();
    let _ = r.take(4096).read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw).into_owned();
    let text = serde_json::from_str::<V>(&text)
        .ok()
        .and_then(|v| Some(v["message"].as_str()?.to_string()))
        .unwrap_or(text);
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    log::redact(&text).chars().take(300).collect()
}
fn causes(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut next = e.source();
    while let Some(s) = next {
        out += &format!(": {s}");
        next = s.source();
    }
    out
}
fn wait(total: Duration, p: &dyn Progress) -> Result<()> {
    let end = Instant::now() + total;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        p.tick("wait", None, None)?;
        std::thread::sleep(left.min(Duration::from_millis(200)));
    }
    Ok(())
}
fn text(row: &V, name: &str, path: &str) -> Result<String> {
    match row.get(name) {
        Some(V::String(s)) => Ok(s.clone()),
        Some(V::Number(n)) => {
            let s = n.to_string();
            Ok(s.strip_suffix(".0").map_or(s.clone(), String::from))
        }
        Some(V::Null) => Ok(String::new()),
        _ => Err(Error::fetch(
            "RESPONSE",
            format!("{path}: {name}がありません"),
        )),
    }
}
fn fields(row: &V, names: &str, path: &str) -> Result<Vec<String>> {
    names.split(',').map(|n| text(row, n, path)).collect()
}

impl MarketDataSource for JQuants {
    fn financials(
        &mut self,
        day: NaiveDate,
        p: &dyn Progress,
    ) -> Result<Vec<crate::events::Event>> {
        let rows = self.all("/fins/summary", &[("date", &day.to_string())], p)?;
        crate::events::from_api(rows, day)
    }
    fn calendar(&mut self, from: NaiveDate, to: NaiveDate) -> Result<Vec<DayPart>> {
        let path = "/markets/calendar";
        let (a, b) = (from.to_string(), to.to_string());
        let rows = self.all(path, &[("from", &a), ("to", &b)], &stockrank_domain::Quiet)?;
        let mut c = Collector::default();
        for r in &rows {
            c.push("calendar", fields(r, "Date,HolDiv", path)?, path)?;
        }
        Ok(c.finish())
    }
    fn day(&mut self, day: NaiveDate, p: &dyn Progress) -> Result<Vec<DayPart>> {
        let date = day.to_string();
        let mut c = Collector::default();
        for (kind, path, names) in [
            (
                "master",
                "/equities/master",
                "Date,Code,CoName,Mkt,S33,ProdCat",
            ),
            (
                "bars",
                "/equities/bars/daily",
                "Date,Code,O,H,L,C,Vo,Va,AdjFactor",
            ),
        ] {
            let rows = self.all(path, &[("date", &date)], p)?;
            if rows.is_empty() {
                return Err(Error::fetch(
                    "NOT_READY",
                    format!("{date}の{kind}は未到着です"),
                ));
            }
            for r in &rows {
                let mut v = fields(r, names, path)?;
                if v[0] != date {
                    return Err(Error::fetch(
                        "WRONG_DATE",
                        format!("{path}: {date}の要求に{}が返されました", v[0]),
                    ));
                }
                if kind == "master" {
                    v.push(text(r, "S33Nm", path).unwrap_or_default());
                }
                c.push(kind, v, path)?;
            }
        }
        Ok(c.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::mpsc,
    };
    use stockrank_domain::Quiet;

    /// 応答を順番に返す試験用サーバー。受け取った要求行を通知する。
    fn serve(replies: Vec<(u16, &'static str)>) -> (JQuants, mpsc::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for (code, body) in replies {
                let (mut s, _) = l.accept().unwrap();
                let mut lines = BufReader::new(s.try_clone().unwrap()).lines();
                tx.send(lines.next().unwrap().unwrap()).unwrap();
                while lines.next().is_some_and(|l| !l.unwrap().is_empty()) {}
                write!(
                    s,
                    "HTTP/1.1 {code} x\r\ncontent-length: {}\r\nconnection: close\r\nlocation: /other\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let q = JQuants::with(
            &base,
            "secret-key".into(),
            Duration::ZERO,
            [Duration::ZERO; 3],
        );
        (q.unwrap(), rx)
    }
    const MASTER: &str = r#"{"data":[{"Date":"2026-12-11","Code":"123A0","CoName":"架空","Mkt":"0111","S33":"3600","S33Nm":"機械","ProdCat":"011"}]}"#;
    const P1: &str = r#"{"data":[{"Date":"2026-12-11","Code":"123A0","O":10.0,"H":12.5,"L":9,"C":11,"Vo":100.0,"Va":1100.0,"AdjFactor":1.0}],"pagination_key":"k1"}"#;
    const P2: &str = r#"{"data":[{"Date":"2026-12-11","Code":"223A0","O":null,"H":null,"L":null,"C":null,"Vo":null,"Va":null,"AdjFactor":1.0}]}"#;
    fn day(q: &mut JQuants) -> Result<Vec<DayPart>> {
        q.day("2026-12-11".parse().unwrap(), &Quiet)
    }

    #[test]
    fn provider_message_is_shown_without_the_key() {
        let (mut q, _rx) = serve(vec![(
            400,
            r#"{"message":"secret-key: covers 2024-10-05 ~ 2026-10-05"}"#,
        )]);
        let e = day(&mut q).unwrap_err();
        assert_eq!(e.code, "HTTP");
        assert!(e.message.contains("***: covers 2024-10-05"), "{e}");
    }
    #[test]
    fn t03_pages_are_joined_after_transient_errors() {
        let (mut q, rx) = serve(vec![
            (429, ""),
            (503, ""),
            (200, MASTER),
            (200, P1),
            (200, P2),
        ]);
        let parts = day(&mut q).unwrap();
        assert_eq!(parts[0].kind, "bars");
        assert_eq!(parts[0].rows["123A0"][1], "12.5");
        assert_eq!(parts[0].rows["223A0"], ["", "", "", "", "", "", "1"]);
        assert_eq!(parts[1].rows["123A0"][4], "機械");
        assert!(rx.iter().last().unwrap().contains("pagination_key=k1"));
    }
    #[test]
    fn t03_incomplete_or_wrong_pages_fail() {
        for (replies, code) in [
            (vec![(200, MASTER), (200, P1), (200, P1)], "PAGE_LOOP"),
            (
                vec![
                    (200, MASTER),
                    (200, P1),
                    (500, ""),
                    (500, ""),
                    (500, ""),
                    (500, ""),
                ],
                "TRANSIENT",
            ),
            (vec![(200, r#"{"data":[]}"#)], "NOT_READY"),
            (
                vec![(
                    200,
                    r#"{"data":[{"Date":"2026-12-14","Code":"123A0","CoName":"x","Mkt":"0111","S33":"1","ProdCat":"011"}]}"#,
                )],
                "WRONG_DATE",
            ),
            (vec![(302, "")], "HTTP"),
        ] {
            assert_eq!(day(&mut serve(replies).0).unwrap_err().code, code);
        }
    }
    #[test]
    fn t13_auth_failure_is_not_retried_and_hides_the_key() {
        for status in [401, 403] {
            let (mut q, rx) = serve(vec![(status, "secret-key")]);
            let e = day(&mut q).unwrap_err();
            assert_eq!(e.code, "AUTH");
            assert!(!e.to_string().contains("secret-key"));
            assert_eq!(rx.iter().count(), 1);
        }
    }
}

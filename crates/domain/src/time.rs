use crate::{Error, Result};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime, TimeZone, Timelike, Utc};
use std::{collections::BTreeMap, sync::Mutex};

pub type Stamp = DateTime<FixedOffset>;
pub fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).unwrap()
}
pub fn at(d: NaiveDate, t: NaiveTime) -> Stamp {
    jst().from_local_datetime(&d.and_time(t)).unwrap()
}
pub fn hm(h: u32, m: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).unwrap()
}
/// 記録用。秒未満を保持する。
pub fn precise(t: Stamp) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%.6f+09:00").to_string()
}
/// 公開用。17章のStampの形式。
pub fn public(t: Stamp) -> String {
    t.format("%Y-%m-%dT%H:%M:%S+09:00").to_string()
}
pub fn parse_stamp(s: &str) -> Result<Stamp> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .filter(|_| s.ends_with("+09:00"))
        .ok_or_else(|| Error::input("BAD_TIME", format!("時刻が不正です: {s}")))
}

pub trait Clock: Send + Sync {
    fn now(&self) -> Stamp;
}
pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> Stamp {
        Utc::now().with_timezone(&jst())
    }
}
/// 試験用。呼び出しごとに予定した時刻へ進め、最後の値を保つ。
pub struct TestClock(Mutex<Vec<Stamp>>);
impl TestClock {
    pub fn new(s: &str) -> Self {
        Self(Mutex::new(vec![DateTime::parse_from_rfc3339(s).unwrap()]))
    }
    pub fn set(&self, s: &str) {
        *self.0.lock().unwrap() = vec![DateTime::parse_from_rfc3339(s).unwrap()];
    }
    pub fn sequence(&self, s: &[&str]) {
        *self.0.lock().unwrap() = s
            .iter()
            .rev()
            .map(|s| DateTime::parse_from_rfc3339(s).unwrap())
            .collect();
    }
}
impl Clock for TestClock {
    fn now(&self) -> Stamp {
        let mut v = self.0.lock().unwrap();
        if v.len() > 1 {
            v.pop().unwrap()
        } else {
            v[0]
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    pub open: NaiveTime,
    pub close: NaiveTime,
}

/// 暦日ごとの休日区分と、日別に指定した取引時刻。
#[derive(Clone, Default, Debug)]
pub struct Calendar {
    pub days: BTreeMap<NaiveDate, u8>,
    pub sessions: BTreeMap<NaiveDate, Session>,
}
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Window {
    pub buy_day: NaiveDate,
    pub eval_day: NaiveDate,
    pub news_from: Option<Stamp>,
    pub news_cutoff: Stamp,
    pub entry_at: Option<Stamp>,
    pub target_at: Option<Stamp>,
}
impl Calendar {
    pub fn is_business(&self, d: NaiveDate) -> Option<bool> {
        self.days.get(&d).map(|v| matches!(v, 1 | 2))
    }
    pub fn business(&self) -> Vec<NaiveDate> {
        self.days
            .iter()
            .filter(|(_, v)| matches!(v, 1 | 2))
            .map(|(d, _)| *d)
            .collect()
    }
    /// 両端を含む範囲に暦日の欠落がないこと。
    pub fn require(&self, from: NaiveDate, to: NaiveDate) -> Result<()> {
        let mut d = from;
        while d <= to {
            if !self.days.contains_key(&d) {
                return Err(Error::fetch(
                    "CALENDAR",
                    format!("カレンダーが不足しています: {d}"),
                ));
            }
            d = d.succ_opt().unwrap();
        }
        Ok(())
    }
    /// n営業日後。途中の暦日が欠けていれば失敗する。
    pub fn after(&self, d: NaiveDate, n: usize) -> Result<NaiveDate> {
        let mut day = d;
        let mut left = n;
        while left > 0 {
            day = day.succ_opt().unwrap();
            match self.is_business(day) {
                Some(true) => left -= 1,
                Some(false) => {}
                None => {
                    return Err(Error::fetch(
                        "CALENDAR",
                        format!("{d}の{n}営業日後までのカレンダーが必要です（{day}なし）"),
                    ))
                }
            }
        }
        Ok(day)
    }
    /// 半日立会日（区分2）は、日別設定がなければ時刻不明とする。
    pub fn session(&self, d: NaiveDate) -> Option<Session> {
        if let Some(s) = self.sessions.get(&d) {
            return Some(*s);
        }
        if self.days.get(&d) != Some(&1) {
            return None;
        }
        // 東証の現物引けは2024年11月5日に15時から15時30分へ延長された。
        let extended = d >= NaiveDate::from_ymd_opt(2024, 11, 5).unwrap();
        Some(Session {
            open: hm(9, 0),
            close: if extended { hm(15, 30) } else { hm(15, 0) },
        })
    }
    pub fn window(&self, t: NaiveDate) -> Result<Window> {
        let buy = self.after(t, 1)?;
        let eval = self.after(t, 5)?;
        Ok(Window {
            buy_day: buy,
            eval_day: eval,
            news_from: self.session(t).map(|s| at(t, s.close)),
            news_cutoff: at(buy, hm(8, 0)),
            entry_at: self.session(buy).map(|s| at(buy, s.open)),
            target_at: self.session(eval).map(|s| at(eval, s.close)),
        })
    }
    /// 設定時刻に達した直近の営業日。
    pub fn target_day(&self, now: Stamp, minute: u32) -> Result<NaiveDate> {
        let today = now.date_naive();
        let started = (now.hour(), now.minute()) >= (18, minute);
        let mut d = today;
        for _ in 0..40 {
            match self.is_business(d) {
                None => {
                    return Err(Error::fetch(
                        "CALENDAR",
                        format!("当日を含むカレンダーが不足しています: {d}"),
                    ))
                }
                Some(true) if d < today || started => return Ok(d),
                _ => d = d.pred_opt().unwrap(),
            }
        }
        Err(Error::fetch("CALENDAR", "直近の営業日を特定できません"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }
    fn cal(from: &str, days: &[u8]) -> Calendar {
        let mut c = Calendar::default();
        let mut x = d(from);
        for v in days {
            c.days.insert(x, *v);
            x = x.succ_opt().unwrap();
        }
        c
    }
    #[test]
    fn t02_dates_skip_holidays_and_count_half_days() {
        let c = cal("2026-12-11", &[1, 0, 0, 1, 1, 1, 1, 1]);
        let w = c.window(d("2026-12-11")).unwrap();
        assert_eq!(w.buy_day, d("2026-12-14"));
        assert_eq!(w.eval_day, d("2026-12-18"));
        assert_eq!(public(w.news_from.unwrap()), "2026-12-11T15:30:00+09:00");
        assert_eq!(public(w.target_at.unwrap()), "2026-12-18T15:30:00+09:00");
        // 年末年始: 12/30まで営業、12/31〜1/3休場。3は休日の先物取引日。
        let c = cal("2026-12-28", &[1, 1, 2, 0, 3, 0, 0, 1, 1]);
        assert_eq!(c.after(d("2026-12-28"), 3).unwrap(), d("2027-01-04"));
        assert_eq!(c.window(d("2026-12-28")).unwrap_err().code, "CALENDAR");
        assert!(c.session(d("2026-12-30")).is_none());
    }
    #[test]
    fn target_day_follows_the_scheduled_minute_and_never_guesses() {
        let c = cal("2026-12-11", &[1, 0, 0, 1]);
        let t = |s: &str| c.target_day(DateTime::parse_from_rfc3339(s).unwrap(), 30);
        assert_eq!(t("2026-12-11T18:30:00+09:00").unwrap(), d("2026-12-11"));
        assert_eq!(t("2026-12-13T12:00:00+09:00").unwrap(), d("2026-12-11"));
        assert_eq!(t("2026-12-14T18:29:59+09:00").unwrap(), d("2026-12-11"));
        assert_eq!(t("2026-12-14T18:30:00+09:00").unwrap(), d("2026-12-14"));
        assert!(t("2026-12-11T18:29:00+09:00").is_err());
        assert!(t("2026-12-15T19:00:00+09:00").is_err());
    }
}

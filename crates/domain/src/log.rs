//! 後から診断するための記録。1日1ファイルのJSON Linesで、所有者だけが読める。
//! 記録の失敗で本来の処理を止めない。APIキーは登録しておくと伏せ字になる。
use crate::{time::precise, Clock, SystemClock};
use chrono::{Duration, NaiveDate};
use serde_json::{json, Value as V};
use std::{
    env, fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, RwLock},
};

const KEEP_DAYS: i64 = 30;
/// 1日分の上限。超えた後は警告とエラーだけを残す。
const MAX_BYTES: u64 = 20 << 20;

struct Log {
    dir: PathBuf,
    program: &'static str,
}
static LOG: RwLock<Option<Log>> = RwLock::new(None);
static SECRETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `$XDG_STATE_HOME/stockrank`。環境が不足していれば記録しない。
pub fn state_dir() -> Option<PathBuf> {
    env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .map(|p| p.join("stockrank"))
}
/// 記録先を決める。異常終了（panic）も記録する。
pub fn init(state: &Path, program: &'static str) {
    static HOOK: OnceLock<()> = OnceLock::new();
    *LOG.write().unwrap_or_else(|e| e.into_inner()) = Some(Log {
        dir: state.join("logs"),
        program,
    });
    HOOK.get_or_init(|| {
        let old = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |i| {
            error("panic", json!({"message": i.to_string()}));
            old(i);
        }));
    });
}
/// 以後の記録とエラー文で伏せる文字列を登録する。
pub fn secret(s: &str) {
    let s = s.trim();
    if s.len() >= 4 {
        let mut v = SECRETS.lock().unwrap_or_else(|e| e.into_inner());
        if !v.iter().any(|x| x == s) {
            v.push(s.into());
        }
    }
}
pub fn redact(s: &str) -> String {
    let v = SECRETS.lock().unwrap_or_else(|e| e.into_inner());
    v.iter().fold(s.into(), |s: String, k| s.replace(k, "***"))
}
pub fn info(event: &str, fields: V) {
    write("info", event, fields);
}
pub fn warn(event: &str, fields: V) {
    write("warn", event, fields);
}
pub fn error(event: &str, fields: V) {
    write("error", event, fields);
}
fn write(level: &str, event: &str, fields: V) {
    let log = LOG.read().unwrap_or_else(|e| e.into_inner());
    let Some(l) = log.as_ref() else { return };
    let now = SystemClock.now();
    let mut o = json!({"at": precise(now), "level": level, "program": l.program,
        "version": env!("CARGO_PKG_VERSION"), "pid": std::process::id(), "event": event});
    if let (Some(o), V::Object(f)) = (o.as_object_mut(), fields) {
        o.extend(f);
    }
    let _ = fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&l.dir);
    let path = l.dir.join(name(now.date_naive()));
    let size = fs::metadata(&path).map(|m| m.len());
    if size.is_err() {
        prune(&l.dir, now.date_naive());
    }
    if level == "info" && size.is_ok_and(|n| n > MAX_BYTES) {
        return;
    }
    // 1行を1回で追記し、同時に動く処理の行が混ざらないようにする。
    if let Ok(mut f) = fs::File::options()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
    {
        let _ = f.write_all(format!("{}\n", redact(&o.to_string())).as_bytes());
    }
}
fn name(day: NaiveDate) -> String {
    format!("stockrank-{day}.jsonl")
}
fn day_of(name: &str) -> Option<NaiveDate> {
    name.strip_prefix("stockrank-")?
        .strip_suffix(".jsonl")?
        .parse()
        .ok()
}
/// 記録ファイルの名前を古い順に返す。
fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| day_of(n).is_some())
        .collect();
    v.sort();
    v
}
/// 保存期間を過ぎた記録。名前が合わないファイルは対象にしない。
pub fn expired(names: &[String], today: NaiveDate) -> Vec<&String> {
    let limit = today - Duration::days(KEEP_DAYS);
    names
        .iter()
        .filter(|n| day_of(n).is_some_and(|d| d < limit))
        .collect()
}
fn prune(dir: &Path, today: NaiveDate) {
    for n in expired(&names(dir), today) {
        let _ = fs::remove_file(dir.join(n));
    }
}
/// 新しい記録を最大 lines 行、古い順に返す。problems は警告とエラーだけ。
pub fn read(state: &Path, lines: usize, problems: bool) -> Vec<V> {
    let dir = state.join("logs");
    let mut out = Vec::new();
    for n in names(&dir).iter().rev() {
        let raw = fs::read(dir.join(n)).unwrap_or_default();
        for l in String::from_utf8_lossy(&raw).lines().rev() {
            if out.len() == lines {
                break;
            }
            // 書込中断で壊れた行も手がかりとして残す。
            let v = serde_json::from_str(l).unwrap_or_else(|_| json!({"level": "warn", "raw": l}));
            if !problems || v["level"] != "info" {
                out.push(v);
            }
        }
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_dated_logs_older_than_30_days_expire() {
        let v = [
            "stockrank-2026-11-27.jsonl",
            "stockrank-2026-11-28.jsonl",
            "stockrank-2026-12-28.jsonl",
            "stockrank-memo.jsonl",
            "stockrank.log",
        ]
        .map(String::from);
        assert_eq!(expired(&v, "2026-12-28".parse().unwrap()), [&v[0]]);
    }
    #[test]
    fn t13_registered_secrets_are_masked() {
        secret("log-test-key\n");
        assert_eq!(redact("x log-test-key y"), "x *** y");
        secret("a");
        assert_eq!(redact("a"), "a");
    }
}

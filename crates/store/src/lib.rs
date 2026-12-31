//! SQLiteの版管理、取込データの保存、バックアップ。
use chrono::NaiveDate;
use rusqlite::{backup::Backup, params, Connection, OpenFlags, OptionalExtension};
use serde_json::Value as V;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use stockrank_domain::{
    sha256,
    time::{precise, Session, Stamp},
    Bar, Calendar, Context, Error, Kind, Result,
};
use stockrank_market_data::{DayData, DayPart, Instrument};

pub const SCHEMA: i64 = 3;
pub const GENERATIONS: usize = 7;

pub struct Store {
    pub db: Connection,
    pub path: PathBuf,
}
/// SQLiteの失敗を、競合と保存失敗に分けて変換する。
pub fn sql(e: rusqlite::Error) -> Error {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked, DiskFull};
    match e.sqlite_error_code() {
        Some(DatabaseBusy | DatabaseLocked) => Error::new(
            Kind::Busy,
            "BUSY",
            "DBを使用中です。少し待って再試行してください",
        ),
        Some(DiskFull) => Error::store("DISK_FULL", "空き容量が不足しています"),
        _ => Error::store("STORE", e.to_string()),
    }
}
/// ある日付・種別に採用する入力版
#[derive(Clone, Debug)]
pub struct Part {
    pub day: NaiveDate,
    pub import_id: i64,
    pub sha: String,
    pub fetched_at: String,
}
pub type Parts = BTreeMap<NaiveDate, Part>;

impl Store {
    pub fn open(path: &Path, now: Stamp) -> Result<Self> {
        let db = Connection::open(path).map_err(sql)?;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        let mut s = Self {
            db,
            path: path.into(),
        };
        s.db.busy_timeout(Duration::from_secs(5)).map_err(sql)?;
        s.db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
        )
        .map_err(sql)?;
        s.migrate(now)?;
        Ok(s)
    }
    /// 書き込みを行わない参照用。DBがなければ None。
    pub fn open_read(path: &Path) -> Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        let db =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
        db.busy_timeout(Duration::from_secs(5)).map_err(sql)?;
        let s = Self {
            db,
            path: path.into(),
        };
        Ok((2..=SCHEMA).contains(&s.version()?).then_some(s))
    }
    fn version(&self) -> Result<i64> {
        self.db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sql)
    }
    fn migrate(&mut self, now: Stamp) -> Result<()> {
        let from = self.version()?;
        if from > SCHEMA {
            return Err(Error::store(
                "DB_VERSION",
                "DBの版が新しすぎます。アプリを更新してください",
            ));
        }
        if from == SCHEMA {
            return Ok(());
        }
        if from > 0 {
            let to = self.backup_dir()?.join(format!(
                "before-v{SCHEMA}-{}.sqlite3",
                now.format("%Y%m%d%H%M%S%6f")
            ));
            self.backup_to(&to)?;
        }
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql)?;
        // 排他の取得中に別プロセスが移行を終えた場合は何もしない。
        let from: i64 = tx
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sql)?;
        if from == SCHEMA {
            return Ok(());
        }
        if from == 0 {
            tx.execute_batch(include_str!("../migrations/001.sql"))
                .map_err(sql)?;
        }
        if from < 2 {
            tx.execute_batch(include_str!("../migrations/002.sql"))
                .map_err(sql)?;
            copy_legacy(&tx, now)?;
        }
        tx.execute_batch(include_str!("../migrations/003.sql"))
            .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    // ---- バックアップ ----
    pub fn backup_dir(&self) -> Result<PathBuf> {
        let d = self.path.parent().unwrap_or(Path::new(".")).join("backups");
        if !d.is_dir() {
            fs::create_dir(&d).or_store("バックアップ先")?;
            fs::set_permissions(&d, fs::Permissions::from_mode(0o700))
                .or_store("バックアップ先")?;
        }
        Ok(d)
    }
    pub fn backup_to(&self, to: &Path) -> Result<()> {
        if to.symlink_metadata().is_ok() {
            return Err(Error::input(
                "EXISTS",
                "バックアップ先に既存のファイルがあります",
            ));
        }
        let mut dst = Connection::open(to).map_err(sql)?;
        fs::set_permissions(to, fs::Permissions::from_mode(0o600)).or_store("バックアップ")?;
        Backup::new(&self.db, &mut dst)
            .and_then(|b| b.run_to_completion(2000, Duration::ZERO, None))
            .map_err(sql)?;
        check(&dst)
    }
    /// 日次コピーを作り、保持世代から外れた日次コピーを返す。
    pub fn daily_backup(&self, now: Stamp) -> Result<(PathBuf, Vec<PathBuf>)> {
        let dir = self.backup_dir()?;
        let to = dir.join(format!("daily-{}.sqlite3", now.format("%Y%m%d-%H%M%S%6f")));
        self.backup_to(&to)?;
        let names = fs::read_dir(&dir)
            .or_store("バックアップ先")?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        let old = expired(names).into_iter().map(|n| dir.join(n)).collect();
        Ok((to, old))
    }

    // ---- 取込 ----
    /// 直前の版と内容が異なる日だけを登録する。差分がなければ None。
    pub fn insert_parts(
        &self,
        source: &str,
        origin: &str,
        digest: &str,
        now: Stamp,
        parts: &[DayPart],
    ) -> Result<Option<i64>> {
        let mut latest = self
            .db
            .prepare_cached("SELECT sha FROM import_days WHERE source=? AND kind=? AND day=? ORDER BY import_id DESC LIMIT 1")
            .map_err(sql)?;
        let mut changed = Vec::new();
        for p in parts {
            let sha = p.digest();
            let old: Option<String> = latest
                .query_row(params![source, p.kind, p.day.to_string()], |r| r.get(0))
                .optional()
                .map_err(sql)?;
            if old.as_ref() != Some(&sha) {
                changed.push((p, sha));
            }
        }
        if changed.is_empty() {
            return Ok(None);
        }
        let rows: usize = changed.iter().map(|(p, _)| p.rows.len()).sum();
        self.db
            .execute(
                "INSERT INTO imports(source,origin,digest,fetched_at,rows,result) VALUES(?,?,?,?,?,'ok')",
                params![source, origin, digest, precise(now), rows as i64],
            )
            .map_err(sql)?;
        let id = self.db.last_insert_rowid();
        let db = &self.db;
        let mut day = db
            .prepare_cached("INSERT INTO import_days VALUES(?,?,?,?,?,?)")
            .map_err(sql)?;
        let mut cal = db
            .prepare_cached("INSERT INTO calendar VALUES(?,?,?)")
            .map_err(sql)?;
        let mut ins = db
            .prepare_cached("INSERT INTO instruments VALUES(?,?,?,?,?,?,?,?)")
            .map_err(sql)?;
        let mut bar = db
            .prepare_cached("INSERT INTO bars VALUES(?,?,?,?,?,?,?,?,?,?)")
            .map_err(sql)?;
        for (p, sha) in changed {
            let d = p.day.to_string();
            day.execute(params![id, source, p.kind, d, sha, p.rows.len() as i64])
                .map_err(sql)?;
            for (code, v) in &p.rows {
                match p.kind {
                    "calendar" => cal.execute(params![id, d, v[0]]),
                    "master" => ins.execute(params![id, d, code, v[0], v[1], v[2], v[3], v[4]]),
                    _ => bar.execute(params![
                        id, d, code, v[0], v[1], v[2], v[3], v[4], v[5], v[6]
                    ]),
                }
                .map_err(sql)?;
            }
        }
        Ok(Some(id))
    }
    pub fn imported(&self, source: &str, digest: &str) -> Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM imports WHERE source=? AND digest=?)",
                [source, digest],
                |r| r.get(0),
            )
            .map_err(sql)
    }
    /// 日付ごとの最新版。as_of があれば、その時刻までに取得した版を優先する。
    pub fn parts(&self, source: &str, kind: &str, as_of: Option<&str>) -> Result<Parts> {
        let mut q = self
            .db
            .prepare_cached(
                "SELECT d.day,d.import_id,d.sha,i.fetched_at FROM import_days d JOIN imports i ON i.id=d.import_id
                 WHERE d.source=? AND d.kind=? ORDER BY d.day,d.import_id",
            )
            .map_err(sql)?;
        let rows = q
            .query_map([source, kind], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sql)?;
        let mut out = Parts::new();
        for r in rows {
            let (day, import_id, sha, fetched_at) = r.map_err(sql)?;
            let day = day.parse().or_store("保存済みの日付")?;
            let p = Part {
                day,
                import_id,
                sha,
                fetched_at,
            };
            let late = |x: &Part| as_of.is_some_and(|t| x.fetched_at.as_str() > t);
            // 取得済みの版があれば、後から届いた訂正で置き換えない。
            if out.get(&day).is_some_and(|old| !late(old) && late(&p)) {
                continue;
            }
            out.insert(day, p);
        }
        Ok(out)
    }
    pub fn calendar(&self, source: &str) -> Result<Calendar> {
        let mut c = Calendar::default();
        let mut q = self
            .db
            .prepare_cached(
                "SELECT c.day,c.hol FROM calendar c JOIN import_days d ON d.import_id=c.import_id AND d.day=c.day
                 AND d.kind='calendar' WHERE d.source=? ORDER BY c.day,c.import_id",
            )
            .map_err(sql)?;
        let rows = q
            .query_map([source], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(sql)?;
        for r in rows {
            let (d, h) = r.map_err(sql)?;
            c.days
                .insert(d.parse().or_store("日付")?, h.parse().or_store("休日区分")?);
        }
        let mut q = self
            .db
            .prepare_cached("SELECT day,open,close FROM sessions ORDER BY id")
            .map_err(sql)?;
        let rows = q
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(sql)?;
        for r in rows {
            let (d, a, b) = r.map_err(sql)?;
            let t = |s: &str| chrono::NaiveTime::parse_from_str(s, "%H:%M").or_store("取引時刻");
            let s = Session {
                open: t(&a)?,
                close: t(&b)?,
            };
            c.sessions.insert(d.parse().or_store("日付")?, s);
        }
        Ok(c)
    }
    pub fn day_data(
        &self,
        day: NaiveDate,
        master: Option<&Part>,
        bars: Option<&Part>,
    ) -> Result<DayData> {
        let d = day.to_string();
        let mut out = DayData {
            version: day_version(master, bars),
            ..Default::default()
        };
        if let Some(p) = master {
            let mut q = self
                .db
                .prepare_cached("SELECT code,name,market,s33,product,s33name FROM instruments WHERE import_id=? AND day=? ORDER BY code")
                .map_err(sql)?;
            let rows = q.query_map(params![p.import_id, d], |r| {
                Ok((
                    r.get(0)?,
                    Instrument {
                        name: r.get(1)?,
                        market: r.get(2)?,
                        sector_code: r.get(3)?,
                        product: r.get(4)?,
                        sector_name: r.get(5)?,
                    },
                ))
            });
            out.master = Some(
                rows.map_err(sql)?
                    .collect::<rusqlite::Result<_>>()
                    .map_err(sql)?,
            );
        }
        if let Some(p) = bars {
            let mut q = self
                .db
                .prepare_cached("SELECT code,o,h,l,c,vo,va,factor FROM bars WHERE import_id=? AND day=? ORDER BY code")
                .map_err(sql)?;
            let rows = q.query_map(params![p.import_id, d], |r| {
                let mut b = Bar {
                    idle: true,
                    ..Bar::default()
                };
                for (i, slot) in [
                    &mut b.o,
                    &mut b.h,
                    &mut b.l,
                    &mut b.c,
                    &mut b.vo,
                    &mut b.va,
                    &mut b.factor,
                ]
                .into_iter()
                .enumerate()
                {
                    let s = r.get_ref(i + 1)?.as_str()?;
                    if !s.is_empty() {
                        *slot = s.parse().unwrap_or(f64::NAN);
                        b.idle &= i == 6;
                    }
                }
                Ok((r.get(0)?, b))
            });
            out.bars = Some(
                rows.map_err(sql)?
                    .collect::<rusqlite::Result<_>>()
                    .map_err(sql)?,
            );
        }
        Ok(out)
    }
    pub fn confirmations(&self, source: &str) -> Result<HashSet<(NaiveDate, String, String)>> {
        let mut q = self
            .db
            .prepare_cached("SELECT day,market,version FROM drop_confirmations WHERE source=?")
            .map_err(sql)?;
        let rows = q
            .query_map([source], |r| {
                Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(sql)?;
        rows.map(|r| {
            let (d, m, v) = r.map_err(sql)?;
            Ok((d.parse().or_store("日付")?, m, v))
        })
        .collect()
    }
    /// 使用した取込版の組を内容から識別して保存する。
    pub fn save_snapshot(
        &self,
        id: &str,
        source: &str,
        used: &[(&str, Part)],
        now: Stamp,
    ) -> Result<()> {
        let first = used.iter().map(|(_, p)| p.day).min();
        let last = used.iter().map(|(_, p)| p.day).max();
        let (Some(first), Some(last)) = (first, last) else {
            return Err(Error::store("STORE", "使用データがありません"));
        };
        let n = self
            .db
            .execute(
                "INSERT OR IGNORE INTO snapshots VALUES(?,?,?,?,?)",
                params![
                    id,
                    source,
                    first.to_string(),
                    last.to_string(),
                    precise(now)
                ],
            )
            .map_err(sql)?;
        if n > 0 {
            let mut q = self
                .db
                .prepare_cached("INSERT INTO snapshot_parts VALUES(?,?,?,?)")
                .map_err(sql)?;
            for (kind, p) in used {
                q.execute(params![id, kind, p.day.to_string(), p.import_id])
                    .map_err(sql)?;
            }
        }
        Ok(())
    }
    pub fn audit(&self, now: Stamp, event: &str, detail: &V) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO audit_events(at,event,detail) VALUES(?,?,?)",
                params![precise(now), event, detail.to_string()],
            )
            .map_err(sql)?;
        Ok(())
    }
}
pub fn day_version(master: Option<&Part>, bars: Option<&Part>) -> String {
    let s = |p: Option<&Part>| p.map_or("-", |p| p.sha.as_str()).to_string();
    sha256(format!("{}:{}", s(master), s(bars)).as_bytes())[..12].into()
}
pub fn check(db: &Connection) -> Result<()> {
    let r: String = db
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(sql)?;
    if r != "ok" {
        return Err(Error::store("INTEGRITY", "DBの整合性検査に失敗しました"));
    }
    Ok(())
}
/// 直近7世代より古い日次コピー。移行前・復元前の退避は対象にしない。
pub fn expired(mut names: Vec<String>) -> Vec<String> {
    names.retain(|n| n.starts_with("daily-") && n.ends_with(".sqlite3"));
    names.sort();
    names.truncate(names.len().saturating_sub(GENERATIONS));
    names
}
/// 試作版の取込データと設定を引き継ぐ。
fn copy_legacy(tx: &rusqlite::Transaction<'_>, now: Stamp) -> Result<()> {
    tx.execute_batch(
        "INSERT INTO imports(id,source,origin,digest,fetched_at,rows,result)
           SELECT id,src,'legacy','legacy-'||id,replace(created,' ','T')||'.000000+00:00',0,'ok' FROM legacy_inputs;",
    )
    .map_err(sql)?;
    let mut q = tx
        .prepare("SELECT id,src,kind,day,body,strftime('%Y-%m-%dT%H:%M:%S',created,'+9 hours')||'.000000+09:00' FROM legacy_inputs ORDER BY id")
        .map_err(sql)?;
    let mut rows = q.query([]).map_err(sql)?;
    while let Some(r) = rows.next().map_err(sql)? {
        let id: i64 = r.get(0).map_err(sql)?;
        let src: String = r.get(1).map_err(sql)?;
        let kind: String = r.get(2).map_err(sql)?;
        let day: String = r.get(3).map_err(sql)?;
        let at: String = r.get(5).map_err(sql)?;
        let body: BTreeMap<String, Vec<String>> =
            serde_json::from_str(&r.get::<_, String>(4).map_err(sql)?).or_store("試作版の取込")?;
        let kind = match kind.as_str() {
            "calendar" => "calendar",
            "master" => "master",
            _ => "bars",
        };
        let mut part = DayPart {
            kind,
            day: day.parse().or_store("日付")?,
            rows: body,
        };
        if kind == "master" {
            part.rows.values_mut().for_each(|v| v.push(String::new()));
        }
        tx.execute(
            "UPDATE imports SET fetched_at=?,rows=? WHERE id=?",
            params![at, part.rows.len() as i64, id],
        )
        .map_err(sql)?;
        tx.execute(
            "INSERT INTO import_days VALUES(?,?,?,?,?,?)",
            params![id, src, kind, day, part.digest(), part.rows.len() as i64],
        )
        .map_err(sql)?;
        for (code, v) in &part.rows {
            match kind {
                "calendar" => {
                    tx.execute("INSERT INTO calendar VALUES(?,?,?)", params![id, day, v[0]])
                }
                "master" => tx.execute(
                    "INSERT INTO instruments VALUES(?,?,?,?,?,?,?,?)",
                    params![id, day, code, v[0], v[1], v[2], v[3], v[4]],
                ),
                _ => tx.execute(
                    "INSERT INTO bars VALUES(?,?,?,?,?,?,?,?,?,?)",
                    params![id, day, code, v[0], v[1], v[2], v[3], v[4], v[5], v[6]],
                ),
            }
            .map_err(sql)?;
        }
    }
    tx.execute(
        "INSERT INTO settings(at,body) SELECT ?,body FROM legacy_config ORDER BY id",
        [precise(now)],
    )
    .map_err(sql)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use stockrank_domain::time::parse_stamp;
    fn dir() -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/test");
        fs::create_dir_all(&root).unwrap();
        tempfile::Builder::new()
            .prefix("store")
            .tempdir_in(root)
            .unwrap()
            .keep()
    }
    fn now(s: &str) -> Stamp {
        parse_stamp(s).unwrap()
    }
    #[test]
    fn t30_migration_keeps_prototype_data_and_a_backup() {
        let d = dir();
        let p = d.join("main.sqlite3");
        let c = Connection::open(&p).unwrap();
        c.execute_batch(include_str!("../migrations/001.sql"))
            .unwrap();
        c.execute_batch(
            r#"INSERT INTO inputs(src,kind,day,body) VALUES('csv','calendar','2026-12-11','{"":["1"]}'),
               ('csv','bars','2026-12-11','{"123A0":["1","2","1","2","3","4","1"]}');
               INSERT INTO config(body) VALUES('{"fee":30,"risk":0.5,"minimum":1.0,"mcp":false}');
               INSERT INTO runs(id,day) VALUES('old','2026-12-11');"#,
        )
        .unwrap();
        drop(c);
        let s = Store::open(&p, now("2026-12-28T10:00:00+09:00")).unwrap();
        assert_eq!(s.calendar("csv").unwrap().days.len(), 1);
        let bars = s.parts("csv", "bars", None).unwrap();
        let day = "2026-12-11".parse().unwrap();
        let data = s.day_data(day, None, bars.get(&day)).unwrap();
        assert!(data.bars.unwrap()[0].1.valid());
        let body: String =
            s.db.query_row("SELECT body FROM settings", [], |r| r.get(0))
                .unwrap();
        let cfg: stockrank_domain::Settings = serde_json::from_str(&body).unwrap();
        assert_eq!(cfg.fee_bp, 30);
        let b = fs::read_dir(d.join("backups"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let old = Connection::open(b).unwrap();
        let id: String = old
            .query_row("SELECT id FROM runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(id, "old");
        let v =
            s.db.query_row("SELECT id FROM legacy_runs", [], |r| r.get::<_, String>(0));
        assert_eq!(v.unwrap(), "old");
    }
    #[test]
    fn corrections_add_versions_and_as_of_prefers_what_was_known() {
        let s = Store::open(
            &dir().join("main.sqlite3"),
            now("2026-12-01T00:00:00+09:00"),
        )
        .unwrap();
        let part = |c: &str| DayPart {
            kind: "bars",
            day: "2026-12-11".parse().unwrap(),
            rows: [(
                "123A0".to_string(),
                ["1", "2", "1", c, "3", "4", "1"].map(String::from).to_vec(),
            )]
            .into(),
        };
        let add = |c, at| s.insert_parts("csv", "x", c, now(at), &[part(c)]).unwrap();
        let a = add("2", "2026-12-11T17:00:00+09:00").unwrap();
        assert!(add("2", "2026-12-11T18:00:00+09:00").is_none());
        let b = add("1", "2026-12-15T17:00:00+09:00").unwrap();
        let id = |t| {
            s.parts("csv", "bars", t)
                .unwrap()
                .values()
                .next()
                .unwrap()
                .import_id
        };
        assert_eq!(id(None), b);
        assert_eq!(id(Some("2026-12-11T18:30:00.000000+09:00")), a);
        assert_eq!(id(Some("2026-12-01T18:30:00.000000+09:00")), b);
    }
    #[test]
    fn only_old_daily_backups_expire() {
        let mut v: Vec<_> = (1..=9)
            .map(|i| format!("daily-2026120{i}.sqlite3"))
            .collect();
        v.push("before-v2-1.sqlite3".into());
        v.push("memo.txt".into());
        assert_eq!(
            expired(v),
            ["daily-20261201.sqlite3", "daily-20261202.sqlite3"]
        );
    }
}

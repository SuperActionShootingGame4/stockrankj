use chrono::{NaiveDate, NaiveTime};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{json, Value as V};
use std::{
    env, fs,
    io::Read,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};
use stockrank_domain::{
    time::{precise, Stamp},
    Clock, Context, Error, Kind, Progress, Result, Settings,
};
use stockrank_exchange::{private_dir, Exchange};
use stockrank_store::{sql, Store};

#[derive(Clone, Debug)]
pub struct Paths {
    pub data: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
}
fn xdg(key: &str, fallback: &str) -> Result<PathBuf> {
    let base = match env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        Some(p) => p,
        None => env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(fallback))
            .ok_or_else(|| Error::input("HOME", "HOMEが設定されていません"))?,
    };
    Ok(base.join("stockrank"))
}
impl Paths {
    pub fn user() -> Result<Self> {
        Ok(Self {
            data: xdg("XDG_DATA_HOME", ".local/share")?,
            config: xdg("XDG_CONFIG_HOME", ".config")?,
            state: xdg("XDG_STATE_HOME", ".local/state")?,
        })
    }
    pub fn demo(&self) -> PathBuf {
        self.data.join("demo")
    }
    /// 1つの領域に収める（デモの保存先指定と試験用）。
    pub fn under(root: &Path) -> Self {
        Self {
            data: root.into(),
            config: root.join("config"),
            state: root.join("state"),
        }
    }
}

pub struct App {
    pub store: Store,
    pub exchange: Exchange,
    pub settings: Settings,
    pub demo: bool,
    pub paths: Paths,
    pub clock: Arc<dyn Clock>,
    pub progress: Box<dyn Progress>,
}
/// 指定した項目だけを変更する。
#[derive(serde::Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct SettingsPatch {
    pub fee_bp: Option<u32>,
    pub risk: Option<f64>,
    pub minimum: Option<f64>,
    pub min_sigma: Option<f64>,
    pub max_sigma: Option<f64>,
    pub ranking: Option<stockrank_domain::Ranking>,
    pub financials: Option<bool>,
    pub markets: Option<Vec<String>>,
    pub mcp: Option<bool>,
    pub source: Option<String>,
    pub import_dir: Option<String>,
    pub price_db: Option<String>,
    pub minute: Option<u32>,
    pub top: Option<u32>,
    pub budget: Option<u64>,
    pub clear_budget: bool,
}
/// 一次更新ジョブの排他。破棄すると解放する。
pub struct JobLock(#[allow(dead_code)] fs::File);

impl App {
    /// demo_dir を指定すると、実運用と別のDB・交換先を使う。
    pub fn open(
        paths: Paths,
        demo_dir: Option<PathBuf>,
        clock: Arc<dyn Clock>,
        progress: Box<dyn Progress>,
    ) -> Result<Self> {
        let demo = demo_dir.is_some();
        let root = demo_dir.unwrap_or_else(|| paths.data.clone());
        if !root.is_absolute() {
            return Err(Error::input("PATH", "保存先は絶対パスで指定してください"));
        }
        private_dir(&root)?;
        let file = if demo { "demo.sqlite3" } else { "main.sqlite3" };
        let store = Store::open(&root.join(file), clock.now())?;
        let saved: Option<String> = store
            .db
            .query_row(
                "SELECT body FROM settings ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        let settings = match saved {
            Some(s) => serde_json::from_str(&s).or_store("設定")?,
            None if !demo => Settings {
                ranking: stockrank_domain::Ranking::Separate,
                ..Settings::default()
            },
            None => Settings::default(),
        };
        let exchange = Exchange::new(
            if demo {
                root.clone()
            } else {
                root.join("exchange")
            },
            demo,
        );
        Ok(Self {
            store,
            exchange,
            settings,
            demo,
            paths,
            clock,
            progress,
        })
    }
    pub fn now(&self) -> Stamp {
        self.clock.now()
    }
    pub fn mode(&self) -> &'static str {
        if self.demo {
            "demo"
        } else {
            "live"
        }
    }
    pub fn live_only(&self) -> Result<()> {
        if self.demo {
            return Err(Error::input("DEMO", "デモでは利用できない操作です"));
        }
        Ok(())
    }
    /// 書込権を先に取る。交換ロックが必要な処理では、必ずロックの取得後に呼ぶ。
    pub fn write(&self) -> Result<Transaction<'_>> {
        Transaction::new_unchecked(&self.store.db, TransactionBehavior::Immediate).map_err(sql)
    }
    pub fn job_lock(&self) -> Result<JobLock> {
        let f = fs::File::options()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(self.store.path.with_extension("lock"))
            .or_store("ジョブの排他")?;
        if f.try_lock().is_err() {
            let id: Option<i64> = self
                .store
                .db
                .query_row("SELECT max(id) FROM jobs WHERE status='running'", [], |r| {
                    r.get(0)
                })
                .map_err(sql)?;
            let id = id.map_or("不明".into(), |v| v.to_string());
            return Err(Error::new(
                Kind::Busy,
                "BUSY",
                format!("別の処理が実行中です（実行ID {id}）"),
            ));
        }
        self.store
            .db
            .execute(
                "UPDATE jobs SET status='interrupted',ended_at=? WHERE status='running'",
                [precise(self.now())],
            )
            .map_err(sql)?;
        Ok(JobLock(f))
    }
    pub fn check_space(&self) -> Result<()> {
        let dir = self.store.path.parent().unwrap_or(Path::new("/"));
        let s = rustix::fs::statvfs(dir).or_store("空き容量")?;
        let size = fs::metadata(&self.store.path).map_or(0, |m| m.len());
        enough(s.f_bavail * s.f_frsize, size)
    }
    /// ジョブの開始と結果を記録しながら実行する。
    pub fn job<T>(
        &self,
        kind: &str,
        day: Option<NaiveDate>,
        f: impl FnOnce() -> Result<(T, Option<String>)>,
    ) -> Result<T> {
        let db = &self.store.db;
        db.execute(
            "INSERT INTO jobs(kind,day,started_at,status) VALUES(?,?,?,'running')",
            params![kind, day.map(|d| d.to_string()), precise(self.now())],
        )
        .map_err(sql)?;
        let id = db.last_insert_rowid();
        let r = f();
        let (status, code, message, run) = match &r {
            Ok((_, run)) => ("ok", None, None, run.clone()),
            Err(e) if e.kind == Kind::Cancelled => {
                ("cancelled", Some(e.code), Some(e.message.clone()), None)
            }
            Err(e) => ("failed", Some(e.code), Some(e.message.clone()), None),
        };
        db.execute(
            "UPDATE jobs SET status=?,code=?,message=?,run_id=?,ended_at=? WHERE id=?",
            params![status, code, message, run, precise(self.now()), id],
        )
        .map_err(sql)?;
        r.map(|v| v.0)
    }

    // ---- 設定 ----
    pub fn change_settings(&mut self, p: SettingsPatch) -> Result<V> {
        self.live_only()?;
        let mut s = self.settings.clone();
        macro_rules! set { ($($f:ident),*) => { $(if let Some(v) = p.$f { s.$f = v; })* } }
        set!(
            fee_bp, risk, minimum, min_sigma, max_sigma, ranking, financials, markets, mcp, source,
            import_dir, price_db, minute, top
        );
        if p.clear_budget {
            s.budget = None;
        }
        if p.budget.is_some() {
            s.budget = p.budget;
        }
        s.validate()?;
        if !s.import_dir.is_empty() && !Path::new(&s.import_dir).is_absolute() {
            return Err(Error::input(
                "SETTINGS",
                "取込先は絶対パスで指定してください",
            ));
        }
        if !s.price_db.is_empty() && !Path::new(&s.price_db).is_absolute() {
            return Err(Error::input(
                "SETTINGS",
                "株価DBは絶対パスで指定してください",
            ));
        }
        // データ源の変更時は、公開範囲と利用条件を確認し直してもらう。
        if s.source != self.settings.source && p.mcp.is_none() {
            s.mcp = false;
        }
        if s != self.settings {
            let tx = self.write()?;
            tx.execute(
                "INSERT INTO settings(at,body) VALUES(?,?)",
                params![
                    precise(self.now()),
                    serde_json::to_string(&s).or_store("設定")?
                ],
            )
            .map_err(sql)?;
            tx.commit().map_err(sql)?;
            let mcp = s.mcp != self.settings.mcp;
            self.settings = s;
            if mcp {
                self.sync_publication()?;
            }
        }
        Ok(json!(self.settings))
    }
    pub fn set_session(&self, day: &str, open: &str, close: &str) -> Result<V> {
        let d: NaiveDate = day.parse().or_input("日付")?;
        let t = |s: &str| {
            NaiveTime::parse_from_str(s, "%H:%M").or_input("時刻はHH:MMで指定してください")
        };
        let (a, b) = (t(open)?, t(close)?);
        if a >= b {
            return Err(Error::input("SESSION", "開始は終了より前にしてください"));
        }
        self.store
            .db
            .execute(
                "INSERT INTO sessions(day,open,close,at) VALUES(?,?,?,?)",
                params![
                    d.to_string(),
                    a.format("%H:%M").to_string(),
                    b.format("%H:%M").to_string(),
                    precise(self.now())
                ],
            )
            .map_err(sql)?;
        Ok(json!({"day": day, "open": open, "close": close}))
    }
    pub fn set_favorite(&self, code: &str, on: bool) -> Result<V> {
        let db = &self.store.db;
        if on {
            db.execute(
                "INSERT OR IGNORE INTO favorites VALUES(?,?)",
                params![code, precise(self.now())],
            )
        } else {
            db.execute("DELETE FROM favorites WHERE code=?", [code])
        }
        .map_err(sql)?;
        Ok(json!({"code": code, "favorite": on}))
    }

    // ---- 秘密情報 ----
    fn key_path(&self) -> PathBuf {
        self.paths.config.join("jquants_api_key")
    }
    pub fn save_api_key(&self, key: &str) -> Result<V> {
        self.live_only()?;
        let key = key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::input("API_KEY", "APIキーの形式が不正です"));
        }
        private_dir(&self.paths.config)?;
        fs::set_permissions(&self.paths.config, fs::Permissions::from_mode(0o700))
            .or_store("設定の保存先")?;
        stockrank_exchange::write_file(&self.key_path(), key.as_bytes(), true)?;
        fs::set_permissions(self.key_path(), fs::Permissions::from_mode(0o600))
            .or_store("APIキー")?;
        Ok(json!({"saved": true}))
    }
    pub fn api_key(&self) -> Result<String> {
        let missing = || Error::fetch("AUTH", "APIキーが登録されていません");
        let mut f = fs::File::open(self.key_path()).map_err(|_| missing())?;
        let mode = f.metadata().map_err(|_| missing())?.permissions().mode();
        if mode & 0o077 != 0 {
            return Err(Error::fetch(
                "AUTH",
                "APIキーのファイル権限が0600ではありません",
            ));
        }
        let mut s = String::new();
        f.read_to_string(&mut s).map_err(|_| missing())?;
        Ok(s.trim().into())
    }
    pub fn has_api_key(&self) -> bool {
        self.key_path().exists()
    }

    // ---- バックアップ ----
    /// 日次コピーを作り、7世代より古い日次コピーを取り除く。
    pub fn backup(&self) -> Result<V> {
        self.check_space()?;
        let (to, old) = self.store.daily_backup(self.now())?;
        let mut removed = Vec::new();
        for p in old {
            fs::remove_file(&p).or_store("古いバックアップ")?;
            removed.push(p);
        }
        Ok(json!({"backup": to, "removed": removed}))
    }
    /// 検査済みのバックアップを復元する。現行版は backups/ に退避して残す。
    pub fn restore(self, from: &Path) -> Result<V> {
        let Self {
            store,
            exchange,
            demo,
            paths,
            clock,
            ..
        } = self;
        let bad = || Error::input("BACKUP", "バックアップを読めません");
        let src = Store::open_read(from).map_err(|_| bad())?.ok_or_else(bad)?;
        stockrank_store::check(&src.db)?;
        let now = clock.now();
        let lock = exchange.lock()?;
        exchange.withdraw(&lock)?;
        let kept = store.backup_dir()?.join(format!(
            "before-restore-{}.sqlite3",
            now.format("%Y%m%d%H%M%S%6f")
        ));
        store.backup_to(&kept)?;
        let Store { mut db, path } = store;
        rusqlite::backup::Backup::new(&src.db, &mut db)
            .and_then(|b| b.run_to_completion(2000, std::time::Duration::ZERO, None))
            .map_err(sql)?;
        stockrank_store::check(&db)?;
        drop(db);
        drop(lock);
        let root = path.parent().map(Path::to_path_buf);
        let app = App::open(
            paths,
            demo.then_some(root).flatten(),
            clock,
            Box::new(stockrank_domain::Quiet),
        )?;
        // 復元元より後の履歴は失われているため、締切済みの日を推測で固定しない。
        let held = if demo { 0 } else { app.hold_due()? };
        app.store.audit(
            now,
            "restore",
            &json!({"from": from, "kept": kept, "held": held}),
        )?;
        app.sync_publication()?;
        Ok(json!({"restored": from, "previous": kept, "held_days": held}))
    }
}
/// 取込と日次コピーのため、DBの2倍に200MiBを加えた余裕を求める。
pub(crate) fn enough(free: u64, db: u64) -> Result<()> {
    if free < db * 2 + 200 * 1024 * 1024 {
        return Err(Error::store(
            "DISK_FULL",
            format!("空き容量が不足しています（残り{}MiB）", free >> 20),
        ));
    }
    Ok(())
}

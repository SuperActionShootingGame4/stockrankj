//! 依頼の公開と提案の受付。MCPと手動取込で同じ受付証跡を使う。
use serde_json::Value as V;
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use stockrank_ai_contract::{
    check_context, check_review, strict_json, Context, Packet, Receipt, Review, DEMO_CONTEXT,
};
use stockrank_domain::{time::precise, time::Stamp, Clock, Error, Kind, Result};

pub const MAX_FILE: u64 = 512 * 1024;

pub struct Exchange {
    pub dir: PathBuf,
    pub demo: bool,
}
/// 交換ロック。破棄すると解放する。
pub struct Lock(#[allow(dead_code)] fs::File);

fn read_failed(what: &str) -> Error {
    Error::store("READ_FAILED", format!("{what}を読めません"))
}
fn write_failed(what: &str) -> Error {
    Error::store(
        "WRITE_FAILED",
        format!("{what}を書き込めません。権限と空き容量を確認してください"),
    )
}
pub fn private_dir(p: &Path) -> Result<()> {
    if let Ok(m) = p.symlink_metadata() {
        if !m.is_dir() {
            return Err(write_failed("保存先（通常のディレクトリではありません）"));
        }
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)
        .map_err(|_| write_failed("ディレクトリ"))
}
pub fn sync_dir(p: &Path) -> Result<()> {
    fs::File::open(p)
        .and_then(|f| f.sync_all())
        .map_err(|_| write_failed("ディレクトリ"))
}
/// 同一ファイルシステム上の一時ファイルから原子的に配置する。
pub fn write_file(path: &Path, raw: &[u8], replace: bool) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let fail = |_| write_failed("ファイル");
    let mut f = tempfile::NamedTempFile::new_in(dir).map_err(fail)?;
    f.write_all(raw).map_err(fail)?;
    f.as_file().sync_all().map_err(fail)?;
    let done = if replace {
        f.persist(path)
    } else {
        f.persist_noclobber(path)
    };
    match done {
        Ok(_) => sync_dir(dir),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(Error::input("EXISTS", "既存のファイルがあります"))
        }
        Err(_) => Err(write_failed("ファイル")),
    }
}
/// 通常ファイルだけを上限付きで読む。シンボリックリンクは追わない。
fn read_json(path: &Path) -> Result<Option<V>> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_file() => {}
        _ => return Err(read_failed("交換ファイル")),
    }
    let mut raw = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_FILE + 1).read_to_end(&mut raw))
        .map_err(|_| read_failed("交換ファイル"))?;
    if raw.len() as u64 > MAX_FILE {
        return Err(Error::input(
            "TOO_LARGE",
            "交換ファイルが512KiBを超えています",
        ));
    }
    strict_json(&raw)
        .map(Some)
        .map_err(|e| Error::input("INVALID_JSON", e.to_string()))
}
fn receive_dir(demo: bool) -> &'static str {
    if demo {
        "demo-queue"
    } else {
        "pending"
    }
}

impl Exchange {
    pub fn new(dir: PathBuf, demo: bool) -> Self {
        Self { dir, demo }
    }
    pub fn lock(&self) -> Result<Lock> {
        private_dir(&self.dir)?;
        let f = fs::File::options()
            .create(true)
            .append(true)
            .open(self.dir.join(".exchange.lock"))
            .map_err(|_| write_failed("交換ロック"))?;
        let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        let end = Instant::now() + Duration::from_secs(5);
        while f.try_lock().is_err() {
            if Instant::now() > end {
                return Err(Error::new(
                    Kind::Busy,
                    "BUSY",
                    "交換先を使用中です。少し待って再試行してください",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(Lock(f))
    }
    fn context_path(&self) -> PathBuf {
        self.dir.join("context.json")
    }
    pub fn receipt_path(&self, id: &str) -> PathBuf {
        self.dir
            .join(receive_dir(self.demo))
            .join(format!("{id}.json"))
    }
    /// MCPから見える現行依頼。デモでは17章の固定依頼を使う。
    pub fn context(&self, _: &Lock) -> Result<Context> {
        let v = if self.demo {
            serde_json::from_str(DEMO_CONTEXT).map_err(|_| Error::input("BAD_CONTEXT", "demo"))?
        } else {
            read_json(&self.context_path())?
                .ok_or_else(|| Error::input("DATA_UNAVAILABLE", "公開中の分析依頼はありません"))?
        };
        check_context(&v, self.demo)
    }
    pub fn publish(&self, lock: &Lock, cx: &Context) -> Result<()> {
        self.withdraw(lock)?;
        let v = serde_json::to_value(cx).map_err(|_| write_failed("依頼"))?;
        check_context(&v, self.demo)?;
        write_file(&self.context_path(), v.to_string().as_bytes(), false)
    }
    /// 公開を止める。旧ファイルは retired/ へ退避して残す。
    pub fn withdraw(&self, _: &Lock) -> Result<()> {
        let p = self.context_path();
        if p.symlink_metadata().is_ok() {
            self.retire(&p, "context")?;
        }
        Ok(())
    }
    fn retire(&self, p: &Path, name: &str) -> Result<()> {
        let dir = self.dir.join("retired");
        private_dir(&dir)?;
        let to = (0..)
            .map(|i| dir.join(format!("{name}.{i}.json")))
            .find(|p| p.symlink_metadata().is_err())
            .unwrap();
        fs::rename(p, to).map_err(|_| write_failed("旧公開ファイル"))?;
        sync_dir(&self.dir)
    }
    /// 失効した依頼の受付証跡を公開領域の外へ移す。DB保存後に呼ぶ。
    pub fn retire_receipt(&self, _: &Lock, id: &str) -> Result<()> {
        let p = self.receipt_path(id);
        if p.symlink_metadata().is_ok() {
            self.retire(&p, id)?;
        }
        Ok(())
    }
    /// 受付IDの一覧（完全な .json だけ）
    pub fn receipts(&self) -> Result<Vec<String>> {
        let dir = self.dir.join(receive_dir(self.demo));
        let Ok(list) = fs::read_dir(dir) else {
            return Ok(vec![]);
        };
        let mut v: Vec<_> = list
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter_map(|n| Some(n.strip_suffix(".json")?.to_string()))
            .filter(|n| !n.starts_with('.'))
            .collect();
        v.sort();
        Ok(v)
    }
    /// 受付ファイルを依頼の原本と照合して読む。
    pub fn read_receipt(&self, cx: &Context, client: &str) -> Result<Option<Packet>> {
        let id = cx.receipt_id(client);
        let Some(v) = read_json(&self.receipt_path(&id))? else {
            return Ok(None);
        };
        let bad = |s: &str| Error::input("BAD_RECEIPT", format!("{id}: {s}"));
        let mut p: Packet = serde_json::from_value(v).map_err(|e| bad(&e.to_string()))?;
        if p.client != client || p.mode != cx.mode || p.receipt_id != id {
            return Err(bad("受付の識別情報が一致しません"));
        }
        if !matches!(p.channel.as_str(), "mcp" | "markdown") {
            return Err(bad("経路が不正です"));
        }
        if !cx.open_at(stockrank_domain::time::parse_stamp(&p.received_at)?)? {
            return Err(bad("受付時間外の記録です"));
        }
        let raw = serde_json::to_value(&p.review).map_err(|e| bad(&e.to_string()))?;
        p.review = check_review(cx, &raw)?;
        Ok(Some(p))
    }
    pub fn status(&self, cx: &Context, client: &str) -> Result<Receipt> {
        Ok(cx.receipt(client, self.read_receipt(cx, client)?.is_some()))
    }
    /// 自枠に1件だけ保存する。recheck は書込後に現行の依頼か確かめる。
    #[allow(clippy::too_many_arguments)]
    pub fn submit(
        &self,
        _: &Lock,
        cx: &Context,
        client: &str,
        channel: &str,
        review: &Review,
        clock: &dyn Clock,
        recheck: impl Fn() -> Result<()>,
    ) -> Result<Receipt> {
        let same = |old: Packet| {
            if old.review == *review {
                Ok(cx.receipt(client, true))
            } else {
                Err(Error::input(
                    "CONFLICT",
                    format!(
                        "{}には異なる内容を受付済みです。新しい依頼版の発行が必要です",
                        old.receipt_id
                    ),
                ))
            }
        };
        if let Some(old) = self.read_receipt(cx, client)? {
            return same(old);
        }
        let open = |now: Stamp| {
            if cx.open_at(now)? {
                Ok(now)
            } else {
                Err(Error::input(
                    "WINDOW_CLOSED",
                    format!("受付は{}から{}の前までです", cx.news_cutoff, cx.entry_at),
                ))
            }
        };
        let now = open(clock.now())?;
        let packet = Packet {
            client: client.into(),
            mode: cx.mode.clone(),
            receipt_id: cx.receipt_id(client),
            received_at: precise(now),
            channel: channel.into(),
            review: review.clone(),
        };
        let raw = serde_json::to_vec(&packet).map_err(|_| write_failed("受付"))?;
        if raw.len() as u64 > MAX_FILE {
            return Err(Error::input("TOO_LARGE", "受付ファイルが512KiBを超えます"));
        }
        let path = self.receipt_path(&packet.receipt_id);
        let dir = path.parent().unwrap();
        private_dir(dir)?;
        let fail = |_| write_failed("受付ファイル");
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(fail)?;
        tmp.write_all(&raw).map_err(fail)?;
        tmp.as_file().sync_all().map_err(fail)?;
        open(clock.now())?;
        recheck()?;
        match tmp.persist_noclobber(&path) {
            Ok(_) => {
                sync_dir(dir)?;
                Ok(cx.receipt(client, true))
            }
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => same(
                self.read_receipt(cx, client)?
                    .ok_or_else(|| read_failed("受付ファイル"))?,
            ),
            Err(_) => Err(write_failed("受付ファイル")),
        }
    }
}

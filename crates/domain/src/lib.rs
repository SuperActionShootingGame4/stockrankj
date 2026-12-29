//! 銘柄・営業日・順位の計算規則。Qt、HTTP、データベースに依存しない。
pub mod bar;
pub mod error;
pub mod log;
pub mod rank;
pub mod settings;
pub mod time;

pub use bar::Bar;
pub use error::{Context, Error, Kind, Result};
pub use rank::{rank, Prediction};
pub use settings::Settings;
pub use time::{Calendar, Clock, Session, SystemClock, TestClock, Window};

pub type Features = [f64; 9];
pub const FEATURE_NAMES: [&str; 9] = [
    "1日騰落率",
    "5日騰落率",
    "20日騰落率",
    "60日騰落率",
    "20日移動平均乖離",
    "日次変動率",
    "売買代金の変化",
    "窓開け",
    "日中値幅",
];
/// 計算方式の版。同一入力の判定に含める。
pub const ALGORITHM: &str = "ridge-1";

pub fn sha256(raw: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(raw)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 進捗の通知先。中止要求があれば Err(Cancelled) を返す。
pub trait Progress {
    fn tick(&self, stage: &str, done: Option<u64>, total: Option<u64>) -> Result<()>;
}
pub struct Quiet;
impl Progress for Quiet {
    fn tick(&self, _: &str, _: Option<u64>, _: Option<u64>) -> Result<()> {
        Ok(())
    }
}

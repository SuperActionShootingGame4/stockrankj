//! CSVとJ-Quantsの入力を同じ内部形式へそろえ、品質を検査する。
pub mod input;
pub mod jquants;
pub mod market;
pub mod synthetic;

pub use input::{read_dir, DayPart, Files, KINDS};
pub use market::{eligible, DayData, Instrument, Market, Quality};

use chrono::NaiveDate;
use stockrank_domain::{Progress, Result};

/// 指定した暦日・営業日の入力を供給する。
pub trait MarketDataSource {
    fn calendar(&mut self, from: NaiveDate, to: NaiveDate) -> Result<Vec<DayPart>>;
    /// 1営業日の銘柄一覧と日足。未到着なら NOT_READY。
    fn day(&mut self, day: NaiveDate, progress: &dyn Progress) -> Result<Vec<DayPart>>;
}

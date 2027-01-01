//! CSV・J-Quants・株価DBの入力を同じ内部形式へそろえ、品質を検査する。
pub mod events;
pub mod input;
pub mod jquants;
pub mod market;
pub mod pricedb;
pub mod synthetic;

pub use input::{read_dir, DayPart, Files, KINDS};
pub use market::{eligible, DayData, Instrument, Market, Quality};

use chrono::NaiveDate;
use stockrank_domain::{Progress, Result};

/// 指定した暦日・営業日の入力を供給する。
pub trait MarketDataSource {
    /// 取込の記録に残す入手元。
    fn origin(&self) -> String {
        "J-Quants API V2".into()
    }
    fn calendar(&mut self, from: NaiveDate, to: NaiveDate) -> Result<Vec<DayPart>>;
    /// 暦日別の決算・会社予想。日足と同一の呼出し間隔で取得する。
    fn financials(
        &mut self,
        _day: NaiveDate,
        _progress: &dyn Progress,
    ) -> Result<Vec<events::Event>> {
        Err(stockrank_domain::Error::fetch(
            "FINANCIALS",
            "財務情報を取得できません",
        ))
    }
    /// 1営業日の銘柄一覧と日足。未到着なら NOT_READY。
    fn day(&mut self, day: NaiveDate, progress: &dyn Progress) -> Result<Vec<DayPart>>;
}

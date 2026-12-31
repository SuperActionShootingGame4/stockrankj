//! 日次処理、選別、順位付け、実績照合、時系列検証、AI提案の採用を統括する。
mod ai;
mod app;
mod backtest;
mod daily;
mod data;
mod demo;
mod events;
mod outcome;
mod plan;
mod portfolio;
pub mod primary;
mod report;
mod selection;
mod validation;

pub use app::{App, Paths, SettingsPatch};
pub use daily::DailyOptions;
pub use data::plan_range;
pub use outcome::{metrics, Outcome, State};
pub use plan::BacktestOptions;
pub use portfolio::PortfolioOptions;
pub use report::EvalFilter;
pub use selection::Choice;
pub use stockrank_exchange::write_file;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub code: String,
    pub name: String,
    pub sector: String,
    pub base_rank: i64,
    pub base_target_yen: f64,
    pub base_trade_bp: i64,
    pub sigma_bp: i64,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub schema_version: String,
    pub mode: String,
    pub run_id: String,
    pub snapshot_id: String,
    pub news_from: String,
    pub news_cutoff: String,
    pub entry_at: String,
    pub target_at: String,
    pub fee_bp: i64,
    pub risk_weight: f64,
    pub candidates: Vec<Candidate>,
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Adjust,
    Unchanged,
    Exclude,
    Unverified,
}
impl Decision {
    pub fn name(self) -> &'static str {
        match self {
            Self::Adjust => "adjust",
            Self::Unchanged => "unchanged",
            Self::Exclude => "exclude",
            Self::Unverified => "unverified",
        }
    }
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub title: String,
    pub url: String,
    pub published_at: String,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReviewRow {
    pub code: String,
    pub decision: Decision,
    pub target_delta_bp: i64,
    pub trade_delta_bp: i64,
    pub reason: String,
    pub sources: Vec<Source>,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub schema_version: String,
    pub run_id: String,
    pub snapshot_id: String,
    pub model_label: String,
    pub market_summary: String,
    pub reviews: Vec<ReviewRow>,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PreviewRow {
    pub code: String,
    pub decision: Decision,
    pub target_yen: f64,
    pub net_bp: i64,
    pub eligible: bool,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Preview {
    pub run_id: String,
    pub snapshot_id: String,
    pub mode: String,
    pub rows: Vec<PreviewRow>,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub run_id: String,
    pub snapshot_id: String,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Receipt {
    pub run_id: String,
    pub snapshot_id: String,
    pub mode: String,
    pub client: String,
    pub state: String,
    pub receipt_id: String,
}
/// 受付ファイルの内容。旧形式で経路がなければ mcp とする。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Packet {
    pub client: String,
    pub mode: String,
    pub receipt_id: String,
    pub received_at: String,
    #[serde(default = "mcp")]
    pub channel: String,
    pub review: Review,
}
fn mcp() -> String {
    "mcp".into()
}

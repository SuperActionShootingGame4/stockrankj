use crate::{Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Ranking {
    /// 1.2の保存済み設定・採用版を同じ式で再生する。
    #[default]
    Legacy,
    Separate,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    #[serde(alias = "fee")]
    pub fee_bp: u32,
    pub risk: f64,
    pub minimum: f64,
    pub ranking: Ranking,
    /// 分離方式で使う日次変動率の上限（小数）。
    pub max_sigma: f64,
    pub financials: bool,
    /// 日次変動率の下限。0は除外なし
    pub min_sigma: f64,
    pub markets: Vec<String>,
    pub mcp: bool,
    /// csv、jquants-light、jquants-free、db
    pub source: String,
    pub import_dir: String,
    /// 株価DB（SQLite）の絶対パス。未設定なら保存せず、以前の版と同じ内容にする。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub price_db: String,
    /// 定時実行の分（18時台）
    pub minute: u32,
    pub top: u32,
    pub budget: Option<u64>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            fee_bp: 20,
            risk: 0.25,
            minimum: 1e8,
            ranking: Ranking::Legacy,
            max_sigma: 0.03,
            financials: false,
            min_sigma: 0.,
            markets: ["0111", "0112", "0113"].map(String::from).to_vec(),
            mcp: false,
            source: "csv".into(),
            import_dir: String::new(),
            price_db: String::new(),
            minute: 30,
            top: 10,
            budget: None,
        }
    }
}
impl Settings {
    pub fn risk_weight(&self) -> f64 {
        match self.ranking {
            Ranking::Legacy => self.risk,
            Ranking::Separate => 0.,
        }
    }

    pub fn fee(&self) -> f64 {
        f64::from(self.fee_bp) / 10000.
    }
    pub fn validate(&self) -> Result<()> {
        let bad = |s: &str| Err(Error::input("SETTINGS", s));
        if self.fee_bp > 500 {
            return bad("費用は0〜500bpの整数です");
        }
        if !(0.0..=2.).contains(&self.risk) {
            return bad("リスク係数は0〜2です");
        }
        if !self.minimum.is_finite() || self.minimum < 0. {
            return bad("最低売買代金は0以上です");
        }
        if !(0.0..=0.1).contains(&self.min_sigma) {
            return bad("日次変動率の下限は0〜10%です");
        }
        if !(0. < self.max_sigma && self.max_sigma <= 1.)
            || (self.ranking == Ranking::Separate && self.min_sigma > self.max_sigma)
        {
            return bad("変動率上限は0%超100%以下で、分離方式では下限以上にしてください");
        }
        if self.markets.is_empty()
            || self
                .markets
                .iter()
                .any(|m| !matches!(m.as_str(), "0111" | "0112" | "0113"))
        {
            return bad("対象市場は0111・0112・0113から1つ以上選んでください");
        }
        if !matches!(
            self.source.as_str(),
            "csv" | "jquants-light" | "jquants-free" | "db"
        ) {
            return bad("データ源はcsv・jquants-light・jquants-free・dbのいずれかです");
        }
        if self.minute > 59 {
            return bad("定時実行は18時00分〜18時59分です");
        }
        if self.top == 0 || self.budget == Some(0) {
            return bad("上位件数と予算は正の整数です");
        }
        Ok(())
    }
    /// 予測に影響する条件だけの正規表現。表示設定やMCPの有無は含めない。
    pub fn fingerprint(&self) -> String {
        let mut m = self.markets.clone();
        m.sort();
        m.dedup();
        let mut s = format!(
            "fee={};risk={:?};minimum={:?};markets={}",
            self.fee_bp,
            self.risk_weight(),
            self.minimum,
            m.join(",")
        );
        if self.ranking == Ranking::Separate {
            s += &format!(";ranking=separate;max_sigma={:?}", self.max_sigma);
        }
        if self.financials {
            s += ";financials=1";
        }
        // 下限なしは、この設定がなかった版と同じ条件として扱う。
        if self.min_sigma > 0. {
            s += &format!(";min_sigma={:?}", self.min_sigma);
        }
        s
    }
}

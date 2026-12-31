//! 資金検証は順位別集計と独立。翌朝以降の実績で注文対象を選び直さない。
use crate::outcome::{seen, Seen};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as V};
use stockrank_domain::{Error, Result};
use stockrank_market_data::Market;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PortfolioOptions {
    pub capital: u64,
    pub lot: u32,
    pub daily_bp: u32,
    pub allow_duplicates: bool,
}
impl Default for PortfolioOptions {
    fn default() -> Self {
        Self {
            capital: 10_000_000,
            lot: 100,
            daily_bp: 2000,
            allow_duplicates: false,
        }
    }
}
impl PortfolioOptions {
    pub(crate) fn validate(&self) -> Result<()> {
        if !(1..=1_000_000_000_000_000).contains(&self.capital)
            || self.lot == 0
            || !(1..=10_000).contains(&self.daily_bp)
        {
            return Err(Error::input(
                "PORTFOLIO",
                "初期資金は1〜10の15乗円、売買単位は正の整数、1日の配分は1〜10000bpです",
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Holding {
    code: String,
    entry: usize,
    cost: f64,
    shares: Option<f64>,
}

/// 実績を含まない、順位確定時の注文候補。
pub(crate) type Orders = Vec<(String, f64)>;

#[derive(Default, Serialize)]
struct Counts {
    signals: usize,
    bought: usize,
    sold: usize,
    duplicate: usize,
    insufficient: usize,
    gap: usize,
    no_entry: usize,
    unknown_entry: usize,
    unknown_exit: usize,
    unpriced_days: usize,
    max_positions: usize,
}

/// first は最初の基準日の市場データ上の添字。最終注文の売却日まで進める。
pub(crate) fn simulate(
    m: &Market,
    first: usize,
    orders: &[Orders],
    k: usize,
    fee: f64,
    opt: &PortfolioOptions,
) -> V {
    let initial = opt.capital as f64;
    let mut cash = initial;
    let mut fees = 0.;
    let lot = f64::from(opt.lot);
    let daily = initial * f64::from(opt.daily_bp) / 10000.;
    let mut holdings: Vec<Holding> = Vec::new();
    let mut counts = Counts::default();
    let mut daily_values = Vec::new();
    let mut ledger = Vec::new();
    let mut peak = cash;
    let mut max_drawdown = 0_f64;
    for i in first + 1..=first + orders.len() + 4 {
        let date = m.days[i];
        // 前日終値で整数単元を決め、始値で予算を超えた注文は見送る。
        // 余りや見送り分は再配分せず、当日引けの入金も使わない。
        let slot = daily.min(cash) / k as f64;
        if let Some(candidates) = orders.get(i - first - 1) {
            for (code, close) in candidates.iter().take(k) {
                counts.signals += 1;
                let entry =
                    |action: &str| json!({"date":date,"code":code,"action":action,"budget":slot});
                if !opt.allow_duplicates && holdings.iter().any(|h| h.code == *code) {
                    ledger.push(entry("重複"));
                    counts.duplicate += 1;
                    continue;
                }
                let shares = (slot / (close * lot * (1. + fee))).floor() * lot;
                if shares < lot {
                    ledger.push(entry("資金不足"));
                    counts.insufficient += 1;
                    continue;
                }
                match seen(m, i, code) {
                    Seen::Bar(b) if b.valid() => {
                        let price = b.o * shares;
                        let charge = price * fee;
                        let cost = price + charge;
                        if cost > slot || cost > cash {
                            ledger.push(entry("始値で予算超過"));
                            counts.gap += 1;
                            continue;
                        }
                        fees += charge;
                        cash -= cost;
                        counts.bought += 1;
                        holdings.push(Holding {
                            code: code.clone(),
                            entry: i,
                            cost,
                            shares: Some(shares),
                        });
                        ledger.push(
                            json!({"date":date,"code":code,"action":"買付","shares":shares,
                            "open":b.o,"budget":slot,"fee":charge,"cost":cost}),
                        );
                    }
                    Seen::Unknown => {
                        // 約定の有無を判定できず、予算の再利用も成績の確定もできない。
                        counts.unknown_entry += 1;
                        cash -= slot;
                        holdings.push(Holding {
                            code: code.clone(),
                            entry: i,
                            cost: slot,
                            shares: None,
                        });
                        ledger.push(entry("買付不明・資金保留"));
                    }
                    _ => {
                        counts.no_entry += 1;
                        ledger.push(entry("買付不成立"));
                    }
                }
            }
        }
        counts.max_positions = counts.max_positions.max(holdings.len());
        let mut value = Some(0.);
        holdings.retain_mut(|h| {
            let Some(shares) = h.shares else {
                value = None;
                return true;
            };
            let b = seen(m,i,&h.code);
            // 買付日の始値はすでに当日基準なので、翌日から係数を適用する。
            let quote = match b {
                Seen::Bar(b) => {
                    let units = if i == h.entry { shares } else { shares / b.factor };
                    h.shares = Some(units);
                    b.valid().then_some(units*b.c).filter(|v|v.is_finite())
                }
                _ => {h.shares = None; None}
            };
            if i == h.entry + 4 {
                if let Some(proceeds) = quote {
                    cash += proceeds;
                    counts.sold += 1;
                    ledger.push(json!({"date":date,"code":h.code,"action":"売却","entry":m.days[h.entry],
                        "proceeds":proceeds,"pnl":proceeds-h.cost}));
                    return false;
                }
                h.shares = None;
                ledger.push(json!({"date":date,"code":h.code,"action":"売却不能・資金保留","entry":m.days[h.entry]}));
            }
            value = value.zip(quote).map(|(a,b)|a+b);
            true
        });
        let equity = value.map(|v| v + cash);
        let drawdown = equity.map(|v| {
            peak = peak.max(v);
            let dd = v / peak - 1.;
            max_drawdown = max_drawdown.min(dd);
            dd
        });
        if equity.is_none() {
            counts.unpriced_days += 1;
        }
        daily_values.push(json!({"day":date,"cash":cash,"positions":holdings.len(),
            "market_value":value,"equity":equity,"drawdown":drawdown}));
    }
    counts.unknown_exit = counts.bought - counts.sold;
    let end = holdings.is_empty().then_some(cash);
    let locked: Vec<_> = holdings
        .iter()
        .map(|h| json!({"code":h.code,"entry":m.days[h.entry],"cost":h.cost}))
        .collect();
    json!({"settings":opt,"counts":counts,"end_cash":cash,"fees":fees,
        "ending_equity":end,"total_return":end.map(|v| v/initial-1.),
        "max_drawdown":(counts.unpriced_days==0).then_some(max_drawdown),
        "locked":locked,"days":daily_values,"ledger":ledger})
}

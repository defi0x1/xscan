use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dex {
    UniV2,
    UniV3,
    UniV4,
    PotatoV2,
}
impl Dex {
    /// Value stored in `pools.dex`.
    pub fn as_str(self) -> &'static str {
        match self {
            Dex::UniV2 => "uni_v2",
            Dex::UniV3 => "uni_v3",
            Dex::UniV4 => "uni_v4",
            Dex::PotatoV2 => "potato_v2",
        }
    }
    pub fn parse(s: &str) -> Option<Dex> {
        [Dex::UniV2, Dex::UniV3, Dex::UniV4, Dex::PotatoV2].into_iter().find(|d| d.as_str() == s)
    }
    pub fn label(self) -> &'static str {
        match self {
            Dex::UniV2 => "Uniswap V2",
            Dex::UniV3 => "Uniswap V3",
            Dex::UniV4 => "Uniswap V4",
            Dex::PotatoV2 => "PotatoSwap",
        }
    }
}

/// One entry of eth_getLogs, already lowercased and parsed.
#[derive(Debug, Clone)]
pub struct RawLog {
    pub address: String,
    pub topics: Vec<String>,
    pub data: Vec<u8>,
    pub block: u64,
    pub log_index: u64,
    pub tx: String,
}

#[derive(Debug, Clone)]
pub struct TokenMeta {
    pub symbol: String,
    pub name: String,
    pub decimals: u8,
    pub total_supply: alloy_primitives::U256,
}

/// Sent by the collector after each committed block range.
#[derive(Debug, Clone)]
pub struct Tick {
    pub block: u64,
    /// Unix seconds of `block`. Use this as "now", not the wall clock.
    pub now: i64,
    /// False while backfilling. Nothing may be flagged while false.
    pub caught_up: bool,
    /// Tokens with a swap or liquidity event in this range.
    pub touched: Vec<String>,
}

/// Current market state of a token across its pools.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Market {
    pub price_usd: f64,
    pub mcap_usd: f64,
    pub liquidity_usd: f64,
    pub main_pool: String,
    pub dex: Dex,
}

/// None always means "no data", never "safe". Percentages are 0..=100. Stored as JSON in tokens.risk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Risk {
    pub honeypot: Option<bool>,
    pub cannot_buy: Option<bool>,
    pub cannot_sell_all: Option<bool>,
    pub mintable: Option<bool>,
    pub verified: Option<bool>,
    pub buy_tax_pct: Option<f64>,
    pub sell_tax_pct: Option<f64>,
    pub top10_pct: Option<f64>,
    /// top10_pct is from GeckoTerminal, which may count the liquidity pool as a holder. Shown with "~".
    #[serde(default)]
    pub top10_approx: bool,
    pub dev_pct: Option<f64>,
    pub dev_rug_count: Option<u32>,
    /// OKX tags it as a tokenized stock.
    pub rwa: Option<bool>,
}
impl Risk {
    /// Hard flags: the token must not be flagged.
    pub fn blocks_flag(&self) -> bool {
        [self.honeypot, self.cannot_buy, self.cannot_sell_all, self.rwa].contains(&Some(true))
    }
}

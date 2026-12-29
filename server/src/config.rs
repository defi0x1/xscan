use alloy_primitives::Address;
use anyhow::{Context, Result};
use std::env;

pub struct Okx {
    pub key: String,
    pub secret: String,
    pub passphrase: String,
}

pub struct Config {
    pub rpc_urls: Vec<String>,
    pub database_url: String,
    pub okx: Option<Okx>,
    pub min_liq: f64,
    pub min_buyers: u32,
    pub min_sellers: u32,
    pub max_age_h: f64,
    /// Blocks to read back on a fresh database.
    pub backfill_blocks: u64,
    /// Tokens below this liquidity get no wallet lookups and no risk check.
    pub watch_liq: f64,
    pub listen: String,
    /// The deployed XscanBoost, lowercase. None = no boost feature.
    pub boost_contract: Option<String>,
}

fn var(k: &str) -> Option<String> {
    env::var(k).ok().filter(|v| !v.trim().is_empty())
}
fn num<T: std::str::FromStr>(k: &str, d: T) -> Result<T> {
    match var(k) {
        None => Ok(d),
        Some(v) => v.trim().parse().ok().with_context(|| format!("{k} is not a valid number")),
    }
}

fn address(k: &str) -> Result<Option<String>> {
    let Some(v) = var(k) else { return Ok(None) };
    let a = v.trim().parse::<Address>().ok().filter(|a| !a.is_zero());
    Ok(Some(format!("{:#x}", a.with_context(|| format!("{k} is not a valid address"))?)))
}

impl Config {
    pub fn from_env() -> Result<Config> {
        Ok(Config {
            rpc_urls: var("RPC_URLS")
                .unwrap_or("https://rpc.xlayer.tech,https://xlayerrpc.okx.com".into())
                .split(',')
                .map(|s| s.trim().to_string())
                .collect(),
            database_url: var("DATABASE_URL").unwrap_or("postgres://xscan:xscan@localhost:5432/xscan".into()),
            okx: match (var("OKX_KEY"), var("OKX_SECRET"), var("OKX_PASSPHRASE")) {
                (Some(key), Some(secret), Some(passphrase)) => Some(Okx { key, secret, passphrase }),
                _ => None,
            },
            min_liq: num("MIN_LIQ", 10_000.0)?,
            min_buyers: num("MIN_BUYERS", 40)?,
            min_sellers: num("MIN_SELLERS", 10)?,
            max_age_h: num("MAX_AGE_H", 6.0)?,
            backfill_blocks: num("BACKFILL_BLOCKS", 86_400)?,
            watch_liq: num("WATCH_LIQ", 1_000.0)?,
            listen: var("LISTEN").unwrap_or("127.0.0.1:8090".into()),
            boost_contract: address("BOOST_CONTRACT")?,
        })
    }
}

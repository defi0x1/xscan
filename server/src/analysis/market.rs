use crate::{
    Ctx,
    chain::{
        constants::{OKB_PRICE_POOL, quote},
        rpc::{Rpc, call_at},
    },
    db::Db,
    types::{Dex, Market, TokenMeta},
};
use alloy_primitives::{Address, U256, hex};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::{collections::HashMap, time::Duration};
use tokio::sync::watch;

const SLOT0: [u8; 4] = [0x38, 0x50, 0xc7, 0xbd];
const BALANCE_OF: [u8; 4] = [0x70, 0xa0, 0x82, 0x31];
/// symbol(), name(), decimals(), totalSupply()
const META_CALLS: [&str; 4] = ["0x95d89b41", "0x06fdde03", "0x313ce567", "0x18160ddd"];
const MAX_TEXT_CHARS: usize = 64;

/// Read the OKB price once.
pub async fn read_okb_price(rpc: &Rpc) -> Result<f64> {
    let data = rpc.eth_call(OKB_PRICE_POOL, SLOT0.to_vec()).await?.context("OKB price pool: empty slot0")?;
    let sqrt = word(&data, 0).context("OKB price pool: short slot0")?;
    okb_from_sqrt(sqrt).context("OKB price pool: unusable price")
}

/// The OKB price at each block. None where the node does not have it any more.
pub async fn okb_prices_at(rpc: &Rpc, blocks: &[u64]) -> Vec<Option<f64>> {
    let slot0 = hex::encode_prefixed(SLOT0);
    let calls = blocks.iter().map(|b| call_at(OKB_PRICE_POOL, &slot0, *b)).collect();
    match rpc.batch(calls).await {
        Ok(found) => {
            let price = |v: &Option<Value>| okb_from_sqrt(word(&hex::decode(v.as_ref()?.as_str()?).ok()?, 0)?);
            found.iter().map(price).collect()
        }
        Err(e) => {
            tracing::warn!("no old OKB prices: {e:#}");
            vec![None; blocks.len()]
        }
    }
}

/// Refresh the OKB price every minute forever.
pub async fn run_okb_price(rpc: Rpc, tx: watch::Sender<f64>) -> Result<()> {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        match read_okb_price(&rpc).await {
            Ok(price) => {
                tx.send_replace(price);
            }
            Err(e) => tracing::warn!("OKB price refresh failed, keeping the last value: {e:#}"),
        }
    }
}

/// Tokens without usable decimals or supply are missing from the map.
pub async fn fetch_token_meta(rpc: &Rpc, tokens: &[String]) -> Result<HashMap<String, TokenMeta>> {
    let calls = tokens
        .iter()
        .flat_map(|t| META_CALLS.map(|data| ("eth_call".to_string(), json!([{ "to": t, "data": data }, "latest"]))))
        .collect();
    let results = rpc.batch(calls).await?;
    Ok(tokens
        .iter()
        .zip(results.chunks(META_CALLS.len()))
        .filter_map(|(t, r)| Some((t.clone(), decode_meta(t, r)?)))
        .collect())
}

fn decode_meta(token: &str, results: &[Option<Value>]) -> Option<TokenMeta> {
    let bytes = |i: usize| hex::decode(results.get(i)?.as_ref()?.as_str()?).ok();
    let decimals = u8::try_from(word(&bytes(2)?, 0)?).ok()?;
    let total_supply = word(&bytes(3)?, 0)?;
    if total_supply.is_zero() {
        return None;
    }
    let symbol = bytes(0).and_then(|b| decode_text(&b));
    let name = bytes(1).and_then(|b| decode_text(&b));
    let symbol = symbol.or_else(|| name.clone()).unwrap_or_else(|| token.chars().take(10).collect());
    Some(TokenMeta { name: name.unwrap_or_else(|| symbol.clone()), symbol, decimals, total_supply })
}

/// ABI string, or bytes32 as some old tokens return. None when nothing readable is left.
fn decode_text(data: &[u8]) -> Option<String> {
    let raw = if data.len() == 32 {
        data
    } else {
        let offset = usize::try_from(word(data, 0)?).ok()?;
        let tail = data.get(offset..)?;
        let len = usize::try_from(word(tail, 0)?).ok()?;
        tail[32..].get(..len)?
    };
    // 4 bytes is the longest UTF-8 character: do not decode megabytes to keep 64 characters.
    let raw = &raw[..raw.len().min(MAX_TEXT_CHARS * 4)];
    let text: String = String::from_utf8_lossy(raw)
        .chars()
        .filter(|c| !c.is_control() && *c != char::REPLACEMENT_CHARACTER)
        .take(MAX_TEXT_CHARS)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The 32-byte big-endian word at byte `at`.
fn word(data: &[u8], at: usize) -> Option<U256> {
    Some(U256::from_be_slice(data.get(at..at.checked_add(32)?)?))
}

fn positive(x: f64) -> Option<f64> {
    (x.is_finite() && x > 0.0).then_some(x)
}

fn pow10(decimals: u8) -> f64 {
    10f64.powi(decimals.into())
}

/// sqrtPriceX96 as a plain number: sqrt(raw token1 / raw token0).
fn sqrt_ratio(sqrt_price: U256) -> f64 {
    f64::from(sqrt_price) / 2f64.powi(96)
}

fn okb_from_sqrt(sqrt_price: U256) -> Option<f64> {
    price_from_sqrt(sqrt_price, true, 6, 18, 1.0)
}

/// USD value of one whole quote token.
pub fn quote_usd(quote_address: &str, okb_usd: f64) -> Option<f64> {
    let q = quote(quote_address)?;
    if q.is_okb { positive(okb_usd) } else { Some(1.0) }
}

/// USD price of one whole token from V2 reserves (raw).
pub fn price_from_reserves(
    reserve_quote: U256,
    reserve_token: U256,
    quote_decimals: u8,
    token_decimals: u8,
    quote_usd: f64,
) -> Option<f64> {
    let quote = f64::from(reserve_quote) / pow10(quote_decimals);
    let token = f64::from(reserve_token) / pow10(token_decimals);
    positive(quote / token * quote_usd)
}

/// USD price of one whole token from sqrtPriceX96.
pub fn price_from_sqrt(
    sqrt_price: U256,
    quote_is_0: bool,
    quote_decimals: u8,
    token_decimals: u8,
    quote_usd: f64,
) -> Option<f64> {
    let ratio = sqrt_ratio(sqrt_price).powi(2);
    let quote_per_token = if quote_is_0 { 1.0 / ratio } else { ratio };
    positive(quote_per_token * pow10(token_decimals) / pow10(quote_decimals) * quote_usd)
}

/// Raw quote amount held by V4 positions (tick_lower, tick_upper, liquidity) at the current price.
/// USD in a pool: the quote side plus the token side, the latter never above the quote side. Tokens without quote
/// against them cannot be sold for anything, and doubling the quote would overstate a pool that is mostly quote.
pub fn pool_usd(quote_usd: f64, token_usd: f64) -> f64 {
    quote_usd + token_usd.min(quote_usd)
}

/// Raw (quote, token) amounts in a V4 pool.
pub fn v4_amounts(sqrt_price: U256, quote_is_0: bool, positions: &[(i32, i32, f64)]) -> (f64, f64) {
    let s = sqrt_ratio(sqrt_price);
    let sqrt_at = |tick: i32| 1.0001f64.powf(f64::from(tick) / 2.0);
    let (mut amount0, mut amount1) = (0.0, 0.0);
    for &(lower, upper, liquidity) in positions.iter().filter(|(lower, upper, l)| *l > 0.0 && lower < upper) {
        let (sa, sb) = (sqrt_at(lower), sqrt_at(upper));
        let s = s.clamp(sa, sb);
        amount0 += liquidity * (1.0 / s - 1.0 / sb);
        amount1 += liquidity * (s - sa);
    }
    if quote_is_0 { (amount0, amount1) } else { (amount1, amount0) }
}

struct PoolRow {
    id: String,
    quote: String,
    quote_is_0: bool,
    dex: Dex,
    sqrt_price: Option<U256>,
    reserve_quote: Option<U256>,
    reserve_token: Option<U256>,
    positions: Vec<(i32, i32, f64)>,
}

struct TokenRow {
    decimals: u8,
    supply: U256,
    pools: Vec<PoolRow>,
}

async fn load(db: &Db, token: &str) -> Result<Option<TokenRow>> {
    let mut tx = db.snapshot().await?;
    let row: Option<(i16, String)> = sqlx::query_as("SELECT decimals, total_supply FROM tokens WHERE address = $1")
        .bind(token)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((decimals, supply)) = row else { return Ok(None) };
    type Row = (String, String, bool, String, Option<String>, Option<String>, Option<String>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, quote, quote_is_0, dex, sqrt_price, reserve_quote, reserve_token
         FROM pools WHERE token = $1 ORDER BY created_block, id",
    )
    .bind(token)
    .fetch_all(&mut *tx)
    .await?;
    let number = |s: Option<String>| s.and_then(|s| s.parse::<U256>().ok());
    let mut pools = vec![];
    for (id, quote, quote_is_0, dex, sqrt_price, reserve_quote, reserve_token) in rows {
        let Some(dex) = Dex::parse(&dex) else { continue };
        let positions = if dex == Dex::UniV4 { v4_positions(&mut tx, &id).await? } else { vec![] };
        pools.push(PoolRow {
            id,
            quote,
            quote_is_0,
            dex,
            sqrt_price: number(sqrt_price),
            reserve_quote: number(reserve_quote),
            reserve_token: number(reserve_token),
            positions,
        });
    }
    Ok(Some(TokenRow { decimals: decimals.try_into()?, supply: supply.parse().unwrap_or_default(), pools }))
}

/// (lower tick, upper tick, liquidity) of every open position.
pub(crate) async fn v4_positions(c: &mut PgConnection, pool: &str) -> Result<Vec<(i32, i32, f64)>> {
    let rows: Vec<(i32, i32, String)> =
        sqlx::query_as("SELECT tick_lower, tick_upper, liquidity FROM v4_positions WHERE pool = $1")
            .bind(pool)
            .fetch_all(c)
            .await?;
    Ok(rows.into_iter().map(|(lower, upper, liquidity)| (lower, upper, liquidity.parse().unwrap_or(0.0))).collect())
}

/// (price, liquidity) in USD. None when the pool has no price or an unusable quote.
/// An RPC failure is an error: counting the pool as empty would look like a rug pull.
async fn pool_market(ctx: &Ctx, token: &str, pool: &PoolRow, token_decimals: u8) -> Result<Option<(f64, f64)>> {
    let Some(q) = quote(&pool.quote) else { return Ok(None) };
    let Some(usd) = quote_usd(&pool.quote, *ctx.okb_usd.borrow()) else { return Ok(None) };
    let price = match pool.dex {
        Dex::UniV2 | Dex::PotatoV2 => pool
            .reserve_quote
            .zip(pool.reserve_token)
            .and_then(|(rq, rt)| price_from_reserves(rq, rt, q.decimals, token_decimals, usd)),
        Dex::UniV3 | Dex::UniV4 => {
            pool.sqrt_price.and_then(|s| price_from_sqrt(s, pool.quote_is_0, q.decimals, token_decimals, usd))
        }
    };
    let Some(price) = price else { return Ok(None) };
    let quote_decimals = q.decimals;
    let amounts = match pool.dex {
        Dex::UniV2 | Dex::PotatoV2 => {
            pool.reserve_quote.zip(pool.reserve_token).map(|(q, t)| (f64::from(q), f64::from(t)))
        }
        Dex::UniV3 => {
            let Ok(holder) = pool.id.parse::<Address>() else { return Ok(None) };
            let data = [&BALANCE_OF[..], holder.into_word().as_slice()].concat();
            let quote = ctx.rpc.eth_call(&pool.quote, data.clone()).await?.and_then(|b| word(&b, 0));
            // Every quote token answers balanceOf, so no answer is a fault of the node, not an empty pool.
            let quote = quote.with_context(|| format!("no quote balance for pool {}", pool.id))?;
            // The token itself may refuse; pool_usd then counts the quote twice.
            let held = ctx.rpc.eth_call(token, data).await?.and_then(|b| word(&b, 0));
            Some((f64::from(quote), held.map_or(f64::INFINITY, f64::from)))
        }
        Dex::UniV4 => pool.sqrt_price.map(|s| v4_amounts(s, pool.quote_is_0, &pool.positions)),
    };
    let liquidity = amounts
        .map(|(q, t)| pool_usd(q / pow10(quote_decimals) * usd, t / pow10(token_decimals) * price))
        .filter(|l| l.is_finite());
    Ok(liquidity.map(|l| (price, l)))
}

/// Current state over all pools of `token`; liquidity as in pool_usd. None when no pool has a price yet.
pub async fn token_market(ctx: &Ctx, token: &str) -> Result<Option<Market>> {
    let Some(row) = load(&ctx.db, token).await? else { return Ok(None) };
    let mut total = 0.0;
    let mut main: Option<(f64, f64, &PoolRow)> = None;
    for pool in &row.pools {
        let Some((price, liquidity)) = pool_market(ctx, token, pool, row.decimals).await? else { continue };
        total += liquidity;
        if main.is_none_or(|(_, best, _)| liquidity > best) {
            main = Some((price, liquidity, pool));
        }
    }
    let supply = f64::from(row.supply) / pow10(row.decimals);
    Ok(main.map(|(price, _, pool)| Market {
        price_usd: price,
        mcap_usd: positive(price * supply).unwrap_or(0.0),
        liquidity_usd: total,
        main_pool: pool.id.clone(),
        dex: pool.dex,
    }))
}

/// Total USD volume from `since` on.
pub async fn volume_usd(db: &Db, token: &str, since: i64) -> Result<f64> {
    let sql = "SELECT COALESCE(SUM(usd), 0) FROM swaps WHERE token = $1 AND at >= $2";
    Ok(sqlx::query_scalar(sql).bind(token).bind(since).fetch_one(&mut *db.conn().await?).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chain::constants::{NATIVE, WOKB},
        config::Config,
        db::testing::exec,
    };
    use sqlx::PgPool;
    use std::sync::Arc;

    const USDT0: &str = "0x779ded0c9e1022225f8e0630b35a9b54be713736";

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() <= b.abs() * 1e-6, "{a} != {b}");
    }
    fn raw(whole: f64, decimals: u8) -> U256 {
        U256::from((whole * pow10(decimals)) as u128)
    }
    /// sqrtPriceX96 for raw token1 / raw token0.
    fn sqrt_x96(ratio: f64) -> U256 {
        U256::from((ratio.sqrt() * 2f64.powi(96)) as u128)
    }

    #[test]
    fn a_pool_that_is_mostly_quote_is_not_doubled() {
        // Seen live: GeckoTerminal says $5,938 for this pool.
        close(pool_usd(5324.0, 647.0), 5971.0);
        close(pool_usd(5000.0, 5000.0), 10_000.0);
        close(pool_usd(100.0, 1e9), 200.0);
    }

    #[test]
    fn okb_price() {
        // 1 OKB = 85 USDT0: token1/token0 raw = 1e18 / 85e6.
        close(okb_from_sqrt(sqrt_x96(1e18 / 85e6)).unwrap(), 85.0);
        assert_eq!(okb_from_sqrt(U256::ZERO), None);
    }

    #[test]
    fn quotes() {
        assert_eq!(quote_usd(NATIVE, 85.0), Some(85.0));
        assert_eq!(quote_usd(WOKB, 85.0), Some(85.0));
        assert_eq!(quote_usd(USDT0, 0.0), Some(1.0));
        assert_eq!(quote_usd("0xdead", 85.0), None);
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(quote_usd(WOKB, bad), None);
        }
    }

    #[test]
    fn reserves_price() {
        // 10 OKB against 1,000,000 tokens, then 850 USDT0 against the same with 9 decimals.
        close(price_from_reserves(raw(10.0, 18), raw(1e6, 18), 18, 18, 85.0).unwrap(), 0.00085);
        close(price_from_reserves(raw(850.0, 6), raw(1e6, 9), 6, 9, 1.0).unwrap(), 0.00085);
        assert_eq!(price_from_reserves(U256::ZERO, U256::ZERO, 18, 18, 85.0), None);
        assert_eq!(price_from_reserves(U256::ONE, U256::ZERO, 18, 18, 85.0), None);
        assert_eq!(price_from_reserves(U256::ZERO, U256::ONE, 18, 18, 85.0), None);
        assert_eq!(price_from_reserves(U256::ONE, U256::ONE, 18, 18, f64::NAN), None);
    }

    #[test]
    fn sqrt_price_both_orders() {
        for (qd, td, usd) in [(18u8, 18u8, 85.0), (6, 18, 1.0), (18, 6, 85.0), (6, 9, 1.0)] {
            let quote_per_token = 0.002 / usd * pow10(qd) / pow10(td);
            close(price_from_sqrt(sqrt_x96(quote_per_token), false, qd, td, usd).unwrap(), 0.002);
            close(price_from_sqrt(sqrt_x96(1.0 / quote_per_token), true, qd, td, usd).unwrap(), 0.002);
        }
        assert_eq!(price_from_sqrt(U256::ZERO, true, 18, 18, 85.0), None);
        assert_eq!(price_from_sqrt(U256::ZERO, false, 18, 18, 85.0), None);
        assert_eq!(price_from_sqrt(U256::ONE, false, 18, 18, f64::INFINITY), None);
    }

    #[test]
    fn v4_amounts_in_and_out_of_range() {
        let s = sqrt_x96(1.0);
        let edge = 1.0001f64.powf(500.0);
        // In range: symmetric around price 1.
        close(v4_amounts(s, true, &[(-1000, 1000, 1e18)]).0, 1e18 * (1.0 - 1.0 / edge));
        close(v4_amounts(s, false, &[(-1000, 1000, 1e18)]).0, 1e18 * (1.0 - 1.0 / edge));
        // Price below the range: all token0. Above: all token1.
        assert_eq!(v4_amounts(s, false, &[(1000, 2000, 1e18)]).0, 0.0);
        close(v4_amounts(s, true, &[(1000, 2000, 1e18)]).0, 1e18 * (1.0 / edge - 1.0 / edge / edge));
        assert_eq!(v4_amounts(s, true, &[(-2000, -1000, 1e18)]).0, 0.0);
        close(v4_amounts(s, false, &[(-2000, -1000, 1e18)]).0, 1e18 * (1.0 / edge - 1.0 / edge / edge));
        // Removed, negative and inverted positions count for nothing.
        assert_eq!(v4_amounts(s, true, &[(-10, 10, 0.0), (-10, 10, -5.0), (10, -10, 5.0)]).0, 0.0);
    }

    fn abi_string(s: &[u8]) -> Vec<u8> {
        let mut out = U256::from(32).to_be_bytes::<32>().to_vec();
        out.extend(U256::from(s.len()).to_be_bytes::<32>());
        out.extend(s);
        out.resize(out.len().next_multiple_of(32), 0);
        out
    }

    #[test]
    fn hostile_text() {
        assert_eq!(decode_text(&abi_string(b"PEPE")).unwrap(), "PEPE");
        assert_eq!(decode_text(&abi_string("狗币".as_bytes())).unwrap(), "狗币");
        let mut b32 = [0u8; 32];
        b32[..3].copy_from_slice(b"MKR");
        assert_eq!(decode_text(&b32).unwrap(), "MKR");
        assert_eq!(decode_text(&abi_string(&vec![b'A'; 100_000])).unwrap().len(), MAX_TEXT_CHARS);
        assert_eq!(decode_text(&abi_string("狗".repeat(1000).as_bytes())).unwrap().chars().count(), MAX_TEXT_CHARS);
        assert_eq!(decode_text(&abi_string(b"\0\n\xff ")), None);
        assert_eq!(decode_text(&[]), None);
        assert_eq!(decode_text(&[0xff; 64]), None);
        assert_eq!(decode_text(&[0xff; 33]), None);
        // The length claims more bytes than there are.
        let mut lie = abi_string(b"X");
        lie[63] = 200;
        assert_eq!(decode_text(&lie), None);
    }

    #[test]
    fn meta() {
        let hex = |b: &[u8]| Some(json!(hex::encode_prefixed(b)));
        let num = |n: u64| hex(&U256::from(n).to_be_bytes::<32>());
        let text = |s: &str| hex(&abi_string(s.as_bytes()));
        let token = "0x1234567890abcdef";
        let m = decode_meta(token, &[text("AB"), text("Alpha"), num(18), num(1000)]).unwrap();
        assert_eq!(
            (m.symbol.as_str(), m.name.as_str(), m.decimals, m.total_supply),
            ("AB", "Alpha", 18, U256::from(1000))
        );
        let m = decode_meta(token, &[None, None, num(0), num(1)]).unwrap();
        assert_eq!((m.symbol.as_str(), m.name.as_str()), ("0x12345678", "0x12345678"));
        assert!(decode_meta(token, &[text("AB"), text("A"), None, num(1)]).is_none());
        assert!(decode_meta(token, &[text("AB"), text("A"), num(256), num(1)]).is_none());
        assert!(decode_meta(token, &[text("AB"), text("A"), num(18), num(0)]).is_none());
        assert!(decode_meta(token, &[text("AB"), text("A"), Some(json!("0x")), Some(json!(5))]).is_none());
        assert!(decode_meta(token, &[]).is_none());
    }

    #[sqlx::test]
    async fn market_over_pools(pool: PgPool) {
        let db = Db::from(pool);
        exec(
            &db,
            "INSERT INTO tokens (address, symbol, name, decimals, total_supply)
             VALUES ('t', 'T', 'T', 18, '1000000000000000000000000')",
        )
        .await;
        for (id, quote, dex, sqrt, rq, rt) in [
            // Ignored: no price yet, and a quote that is not one.
            ("empty", WOKB, "uni_v2", None, None, None),
            ("odd", "0xdead", "uni_v2", None, Some(raw(9.0, 18)), Some(raw(1.0, 18))),
            // 10 OKB vs 100,000 tokens: price 0.0085, liquidity 1700.
            ("v2", WOKB, "uni_v2", None, Some(raw(10.0, 18)), Some(raw(1e5, 18))),
            ("v4", NATIVE, "uni_v4", Some(sqrt_x96(1e4)), None, None),
        ] {
            sqlx::query(
                "INSERT INTO pools (id, token, quote, quote_is_0, dex, created_block, sqrt_price, reserve_quote, reserve_token)
                 VALUES ($1, 't', $2, true, $3, 1, $4, $5, $6)",
            )
            .bind(id)
            .bind(quote)
            .bind(dex)
            .bind(sqrt.map(|x| x.to_string()))
            .bind(rq.map(|x| x.to_string()))
            .bind(rt.map(|x| x.to_string()))
            .execute(&mut *db.conn().await.unwrap())
            .await
            .unwrap();
        }
        // Full range at sqrt 100: amount0 = L / 100 = 1 OKB, liquidity 170.
        exec(&db, "INSERT INTO v4_positions VALUES ('v4', -887220, 887220, '100000000000000000000')").await;
        let ctx = Ctx {
            cfg: Arc::new(Config::from_env().unwrap()),
            db: db.clone(),
            rpc: Rpc::new(vec!["http://127.0.0.1:1".into()]),
            okb_usd: watch::channel(85.0).1,
        };
        let m = token_market(&ctx, "t").await.unwrap().unwrap();
        assert_eq!((m.main_pool.as_str(), m.dex), ("v2", Dex::UniV2));
        close(m.price_usd, 0.0085);
        close(m.mcap_usd, 8500.0);
        close(m.liquidity_usd, 1870.0);
        assert!(token_market(&ctx, "unknown").await.unwrap().is_none());
        exec(&db, "DELETE FROM pools WHERE id IN ('v2', 'v4')").await;
        assert!(token_market(&ctx, "t").await.unwrap().is_none());
        assert_eq!(volume_usd(&db, "t", 0).await.unwrap(), 0.0);
    }
}

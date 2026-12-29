//! Keeps the numbers of every new token up to date and flags those that pass the limits.
use crate::{
    Ctx,
    analysis::market,
    chain::{
        constants::{NATIVE, POTATO_V2_FACTORY, QUOTES, Quote, UNI_V2_FACTORY, UNI_V3_FACTORY},
        rpc::call_at,
    },
    db::Db,
    enrich::risk,
    ingest::collector::read_cursor,
    types::{Dex, Market, Tick},
};
use alloy_primitives::{U256, hex};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use sqlx::PgConnection;
use std::collections::{BTreeSet, HashMap, HashSet};
use tokio::sync::broadcast::{self, error::RecvError, error::TryRecvError};

const DAY: i64 = 24 * 3600;
/// Sender lookups per tick over all tokens: about 3 s of the shared 50 calls/s.
const LOOKUPS_PER_TICK: usize = 150;
/// Lookups per token before the next token gets its turn; one RPC batch.
const LOOKUP_CHUNK: usize = 10;

/// Age checks per tick: each takes about 30 calls.
const AGE_CHECKS_PER_TICK: usize = 3;
/// Quote-side USD an earlier pool must hold to count, so that dust in a planted pool cannot hide a new token.
const OLD_POOL_MIN_USD: f64 = 250.0;

/// A flag is permanent, so an unanswered risk check is worth about a minute; a longer outage must not stop the feed.
const RISK_RETRIES: u32 = 10;

#[derive(sqlx::FromRow)]
pub(crate) struct Counts {
    swaps: i64,
    buys: i64,
    buyers: i64,
    sellers: i64,
    complete: bool,
}

/// Swaps from `since` on, and the distinct wallets known so far. Sellers stay 0 until the dev is known, because the dev must not be counted.
async fn counts(c: &mut PgConnection, token: &str, since: i64) -> Result<Counts> {
    let dev: Option<Option<String>> =
        sqlx::query_scalar("SELECT dev FROM tokens WHERE address = $1").bind(token).fetch_optional(&mut *c).await?;
    Ok(sqlx::query_as(
        "SELECT COUNT(*) AS swaps,
                COUNT(*) FILTER (WHERE is_buy) AS buys,
                COUNT(DISTINCT wallet) FILTER (WHERE is_buy) AS buyers,
                COUNT(DISTINCT wallet) FILTER (WHERE NOT is_buy AND wallet <> $2) AS sellers,
                COUNT(*) = COUNT(wallet) AND $2::text IS NOT NULL AS complete
         FROM swaps WHERE token = $1 AND at >= $3",
    )
    .bind(token)
    .bind(dev.flatten())
    .bind(since)
    .fetch_one(c)
    .await?)
}

/// Condition on tokens t; $1 is a day ago. A day from the first liquidity, for flagged tokens until their result is final,
/// and imported ones while someone looks.
macro_rules! tracked {
    () => {
        "(t.first_liq_at >= $1 OR (t.status = 'imported' AND t.viewed_at IS NOT NULL)
          OR EXISTS (SELECT 1 FROM flags f WHERE f.token = t.address AND f.final_at IS NULL))"
    };
}

/// Rewrite the stats row from current state. None when the token has no price or is no longer tracked.
pub(crate) async fn refresh(ctx: &Ctx, token: &str, now: i64) -> Result<Option<(Market, Counts)>> {
    let imported: Option<bool> =
        sqlx::query_scalar(concat!("SELECT t.status = 'imported' FROM tokens t WHERE t.address = $2 AND ", tracked!()))
            .bind(now - DAY)
            .bind(token)
            .fetch_optional(&mut *ctx.db.conn().await?)
            .await?;
    let Some(imported) = imported else { return Ok(None) };
    // The others are younger than a day, or flagged and shown since their start.
    let since = if imported { now - DAY } else { 0 };
    let Some(m) = market::token_market(ctx, token).await? else {
        // A drained pool has no price any more; the old liquidity must not stay on show.
        sqlx::query("UPDATE stats SET liquidity_usd = 0, at = $2 WHERE token = $1")
            .bind(token)
            .bind(now)
            .execute(&mut *ctx.db.conn().await?)
            .await?;
        return Ok(None);
    };
    let volume = market::volume_usd(&ctx.db, token, since).await?;
    let mut c = ctx.db.conn().await?;
    let n = counts(&mut c, token, since).await?;
    sqlx::query(
        "INSERT INTO stats (token, at, main_pool, dex, price_usd, mcap_usd, liquidity_usd, volume_usd,
                            swaps, buys, buyers, sellers, wallets_complete)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
         ON CONFLICT (token) DO UPDATE SET
           at = EXCLUDED.at, main_pool = EXCLUDED.main_pool, dex = EXCLUDED.dex, price_usd = EXCLUDED.price_usd,
           mcap_usd = EXCLUDED.mcap_usd, liquidity_usd = EXCLUDED.liquidity_usd, volume_usd = EXCLUDED.volume_usd,
           swaps = EXCLUDED.swaps, buys = EXCLUDED.buys, buyers = EXCLUDED.buyers, sellers = EXCLUDED.sellers,
           wallets_complete = EXCLUDED.wallets_complete",
    )
    .bind(token)
    .bind(now)
    .bind(&m.main_pool)
    .bind(m.dex.as_str())
    .bind(m.price_usd)
    .bind(m.mcap_usd)
    .bind(m.liquidity_usd)
    .bind(volume)
    .bind(n.swaps)
    .bind(n.buys)
    .bind(n.buyers)
    .bind(n.sellers)
    .bind(n.complete)
    .execute(&mut *c)
    .await?;
    Ok(Some((m, n)))
}

/// After a restart or lag. All of them, because liquidity can also change without a swap.
async fn tracked_tokens(db: &Db, now: i64) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(concat!("SELECT t.address FROM tokens t WHERE ", tracked!()))
        .bind(now - DAY)
        .fetch_all(&mut *db.conn().await?)
        .await?)
}

/// Look up the dev and the next `limit` unknown wallets of `token` in chain order.
/// Returns how many calls were made, and whether to go on: not when nothing is left or a sender is not available yet.
async fn fill_wallets(ctx: &Ctx, token: &str, limit: usize) -> Result<(usize, bool)> {
    let mut c = ctx.db.conn().await?;
    let dev_tx: Option<Option<String>> =
        sqlx::query_scalar("SELECT first_liq_tx FROM tokens WHERE address = $1 AND dev IS NULL")
            .bind(token)
            .fetch_optional(&mut *c)
            .await?;
    let dev_tx = dev_tx.flatten();
    let mut txs: Vec<String> = sqlx::query_scalar(
        "SELECT tx FROM swaps WHERE token = $1 AND wallet IS NULL
         GROUP BY tx ORDER BY MIN(block), MIN(log_index) LIMIT $2",
    )
    .bind(token)
    .bind((limit - usize::from(dev_tx.is_some())) as i64)
    .fetch_all(&mut *c)
    .await?;
    drop(c);
    txs.extend(dev_tx.clone());
    if txs.is_empty() {
        return Ok((0, false));
    }
    let senders = ctx.rpc.senders(&txs).await?;
    let (known, wallets): (Vec<&str>, Vec<&str>) =
        txs.iter().zip(&senders).filter_map(|(tx, wallet)| Some((tx.as_str(), wallet.as_deref()?))).unzip();
    let mut t = ctx.db.write().await?;
    sqlx::query(
        "UPDATE swaps s SET wallet = found.wallet FROM UNNEST($1::text[], $2::text[]) AS found (tx, wallet) WHERE s.tx = found.tx",
    )
    .bind(&known)
    .bind(&wallets)
    .execute(&mut *t)
    .await?;
    if let Some(at) = known.iter().position(|tx| dev_tx.as_deref() == Some(tx)) {
        sqlx::query("UPDATE tokens SET dev = $2 WHERE address = $1")
            .bind(token)
            .bind(wallets[at])
            .execute(&mut *t)
            .await?;
    }
    let n = counts(&mut t, token, 0).await?;
    sqlx::query(
        "UPDATE stats SET swaps = $2, buyers = $3, sellers = $4, wallets_complete = $5, buys = $6 WHERE token = $1",
    )
    .bind(token)
    .bind(n.swaps)
    .bind(n.buyers)
    .bind(n.sellers)
    .bind(n.complete)
    .bind(n.buys)
    .execute(&mut *t)
    .await?;
    t.commit().await?;
    Ok((txs.len(), senders.iter().all(Option::is_some)))
}

/// Spend this tick's lookups, one chunk per token in turn. `last` is the token served last, on this tick or an earlier one.
async fn look_up(ctx: &Ctx, now: i64, last: &mut String) -> Result<()> {
    let mut tokens: Vec<String> = sqlx::query_scalar(
        "SELECT s.token FROM stats s JOIN tokens t ON t.address = s.token
         WHERE NOT s.wallets_complete AND t.first_liq_at >= $1 AND (s.liquidity_usd >= $2 OR t.status = 'flagged')
         ORDER BY s.token <= $3, s.token",
    )
    .bind(now - DAY)
    .bind(ctx.cfg.watch_liq)
    .bind(last.as_str())
    .fetch_all(&mut *ctx.db.conn().await?)
    .await?;
    let mut left = LOOKUPS_PER_TICK;
    while !tokens.is_empty() {
        let mut again = vec![];
        for token in tokens {
            if left == 0 {
                return Ok(());
            }
            *last = token.clone();
            match fill_wallets(ctx, &token, LOOKUP_CHUNK.min(left)).await {
                Ok((asked, more)) => {
                    left -= asked;
                    if more {
                        again.push(token);
                    }
                }
                // rpc.rs has already retried for many seconds: do not spend as long on every other token.
                Err(e) => {
                    tracing::warn!(token, "wallet lookups will be retried: {e:#}");
                    return Ok(());
                }
            }
        }
        tokens = again;
    }
    Ok(())
}

pub(crate) fn word(v: &Option<Value>) -> Option<U256> {
    let bytes = hex::decode(v.as_ref()?.as_str()?).ok()?;
    (bytes.len() >= 32).then(|| U256::from_be_slice(&bytes[..32]))
}

fn pad(address: &str) -> String {
    format!("{:0>64}", address.trim_start_matches("0x"))
}

/// Every V2, PotatoSwap and V3 pool of the token against a known quote, as of `block`. V4 has no such lookup.
pub(crate) async fn factory_pools(ctx: &Ctx, token: &str, block: u64) -> Result<Vec<(&'static Quote, Dex, String)>> {
    let call = |to: &str, data: String| call_at(to, &format!("0x{data}"), block);
    let quotes: Vec<_> = QUOTES.iter().filter(|q| q.address != NATIVE && q.address != token).collect();
    let (mut asked, mut calls) = (vec![], vec![]);
    for q in &quotes {
        let pair = format!("{}{}", pad(token), pad(q.address));
        for (factory, dex) in [(UNI_V2_FACTORY, Dex::UniV2), (POTATO_V2_FACTORY, Dex::PotatoV2)] {
            asked.push((*q, dex));
            calls.push(call(factory, format!("e6a43905{pair}"))); // getPair
        }
        for fee in [100, 500, 3000, 10000] {
            asked.push((*q, Dex::UniV3));
            calls.push(call(UNI_V3_FACTORY, format!("1698ee82{pair}{fee:064x}"))); // getPool
        }
    }
    let found = ctx.rpc.batch(calls).await?;
    let mut pools = vec![];
    for ((q, dex), pool) in asked.into_iter().zip(&found) {
        let pool = word(pool).with_context(|| format!("no factory answer for {token}"))?;
        let pool = format!("0x{pool:040x}");
        if pool != NATIVE {
            pools.push((q, dex, pool));
        }
    }
    Ok(pools)
}

/// True when the token already traded in a V2 or V3 pool that we never saw being created: the token is not new,
/// only its latest pool is. Read at `block`, up to which `pools` is complete. Older V4 pools cannot be found this way.
pub(crate) async fn has_older_pool(ctx: &Ctx, token: &str, block: u64) -> Result<bool> {
    let pools = factory_pools(ctx, token, block).await?;
    let ids: Vec<&str> = pools.iter().map(|(_, _, pool)| pool.as_str()).collect();
    let known: Vec<String> = sqlx::query_scalar("SELECT id FROM pools WHERE id = ANY($1)")
        .bind(&ids)
        .fetch_all(&mut *ctx.db.conn().await?)
        .await?;
    let unknown: Vec<_> =
        pools.iter().filter(|(_, _, pool)| !known.contains(pool)).map(|(q, _, pool)| (*q, pool)).collect();
    let balances =
        unknown.iter().map(|(q, pool)| call_at(q.address, &format!("0x70a08231{}", pad(pool)), block)).collect();
    let balances = ctx.rpc.batch(balances).await?;
    let okb = *ctx.okb_usd.borrow();
    let mut old = false;
    for ((q, pool), balance) in unknown.iter().zip(&balances) {
        let balance = word(balance).with_context(|| format!("no quote balance for pool {pool}"))?;
        let usd = f64::from(balance) / 10f64.powi(q.decimals.into()) * market::quote_usd(q.address, okb).unwrap_or(0.0);
        old |= usd >= OLD_POOL_MIN_USD;
    }
    Ok(old)
}

/// Drop tokens that only look new, also those too old to be flagged: without their real pool the numbers shown are wrong. A token must be in `checked` before it can be flagged.
async fn check_ages(ctx: &Ctx, tick: &Tick, checked: &mut HashSet<String>) -> Result<()> {
    let tokens: Vec<String> = sqlx::query_scalar(
        "SELECT s.token FROM stats s JOIN tokens t ON t.address = s.token
         WHERE t.status <> 'flagged' AND t.first_liq_at >= $1 ORDER BY s.liquidity_usd DESC",
    )
    .bind(tick.now - DAY)
    .fetch_all(&mut *ctx.db.conn().await?)
    .await?;
    let todo: Vec<_> = tokens.into_iter().filter(|t| !checked.contains(t)).take(AGE_CHECKS_PER_TICK).collect();
    for token in todo {
        match has_older_pool(ctx, &token, tick.block).await {
            Ok(old) => {
                if old {
                    tracing::info!(token, "not new: it has an older pool");
                    let mut t = ctx.db.write().await?;
                    sqlx::query("UPDATE tokens SET status = 'expired', first_liq_at = 0 WHERE address = $1")
                        .bind(&token)
                        .execute(&mut *t)
                        .await?;
                    sqlx::query("DELETE FROM stats WHERE token = $1").bind(&token).execute(&mut *t).await?;
                    t.commit().await?;
                }
                checked.insert(token);
            }
            Err(e) => tracing::warn!(token, "age check will be retried: {e:#}"),
        }
    }
    Ok(())
}

/// V3 liquidity can leave without any event we read, and the 24 h of an imported token move on without a trade, so look
/// again every minute.
async fn v3_tokens(ctx: &Ctx, now: i64) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT DISTINCT t.address FROM tokens t JOIN pools p ON p.token = t.address JOIN stats s ON s.token = t.address
         WHERE ((p.dex = 'uni_v3' AND s.liquidity_usd >= $2) OR t.status = 'imported') AND ",
        tracked!()
    ))
    .bind(now - DAY)
    .bind(ctx.cfg.watch_liq)
    .fetch_all(&mut *ctx.db.conn().await?)
    .await?)
}

async fn set_status(c: &mut PgConnection, token: &str, status: &str) -> Result<bool> {
    let done = sqlx::query("UPDATE tokens SET status = $2 WHERE address = $1 AND status = 'watching'")
        .bind(token)
        .bind(status)
        .execute(c)
        .await?;
    Ok(done.rows_affected() == 1)
}

async fn candidates(ctx: &Ctx) -> Result<Vec<String>> {
    let cfg = &ctx.cfg;
    Ok(sqlx::query_scalar(
        "SELECT s.token FROM stats s JOIN tokens t ON t.address = s.token
         WHERE t.status = 'watching' AND s.liquidity_usd >= $1 AND s.buyers >= $2 AND s.sellers >= $3",
    )
    .bind(cfg.min_liq)
    .bind(i64::from(cfg.min_buyers))
    .bind(i64::from(cfg.min_sellers))
    .fetch_all(&mut *ctx.db.conn().await?)
    .await?)
}

/// Flag a token that passed the risk check, on numbers read again: stats may be older than a rug pull.
async fn flag(ctx: &Ctx, token: &str, tick: &Tick) -> Result<()> {
    let cfg = &ctx.cfg;
    let Some((m, n)) = refresh(ctx, token, tick.now).await? else { return Ok(()) };
    // The collector has moved on since the tick, and the price just read may come from those later blocks (1 s each).
    // An earlier time would let trades from before the flag count towards its peak.
    let mut c = ctx.db.conn().await?;
    let block = read_cursor(&mut c).await?.unwrap_or(0);
    let first_liq_at: i64 =
        sqlx::query_scalar("SELECT first_liq_at FROM tokens WHERE address = $1").bind(token).fetch_one(&mut *c).await?;
    drop(c);
    let now = tick.now + block.saturating_sub(tick.block) as i64;
    if (now - first_liq_at) as f64 > cfg.max_age_h * 3600.0 {
        return Ok(());
    }
    if m.liquidity_usd < cfg.min_liq || n.buyers < cfg.min_buyers.into() || n.sellers < cfg.min_sellers.into() {
        return Ok(());
    }
    let mut t = ctx.db.write().await?;
    if set_status(&mut t, token, "flagged").await? {
        sqlx::query(
            "INSERT INTO flags (token, at, price_usd, mcap_usd, liquidity_usd, buyers, sellers, peak_price)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $3)",
        )
        .bind(token)
        .bind(now)
        .bind(m.price_usd)
        .bind(m.mcap_usd)
        .bind(m.liquidity_usd)
        .bind(n.buyers)
        .bind(n.sellers)
        .execute(&mut *t)
        .await?;
        tracing::info!(token, liquidity = m.liquidity_usd, "flagged");
    }
    Ok(t.commit().await?)
}

async fn expire(ctx: &Ctx, now: i64) -> Result<()> {
    let mut t = ctx.db.write().await?;
    sqlx::query("UPDATE tokens SET status = 'expired' WHERE status = 'watching' AND first_liq_at < $1")
        .bind(now as f64 - ctx.cfg.max_age_h * 3600.0)
        .execute(&mut *t)
        .await?;
    Ok(t.commit().await?)
}

#[derive(Default)]
struct State {
    /// Tokens whose stats are out of date: touched, or the last refresh failed.
    pending: BTreeSet<String>,
    last_lookup: String,
    /// Tokens known to have no older pool. Kept in memory: a restart only repeats the check.
    checked: HashSet<String>,
    /// How often a passing token was held back because a risk source did not answer.
    held: HashMap<String, u32>,
    v3_minute: i64,
}

async fn on_tick(ctx: &Ctx, tick: &Tick, state: &mut State) -> Result<()> {
    let (now, caught_up) = (tick.now, tick.caught_up);
    if caught_up && now / 60 != state.v3_minute {
        state.v3_minute = now / 60;
        state.pending.extend(v3_tokens(ctx, now).await?);
    }
    for token in std::mem::take(&mut state.pending) {
        if let Err(e) = refresh(ctx, &token, now).await {
            tracing::warn!(token, "stats will be retried: {e:#}");
            state.pending.insert(token);
        }
    }
    if !caught_up {
        return Ok(());
    }
    check_ages(ctx, tick, &mut state.checked).await?;
    look_up(ctx, now, &mut state.last_lookup).await?;
    expire(ctx, now).await?;
    for token in candidates(ctx).await?.into_iter().filter(|t| state.checked.contains(t)).collect::<Vec<_>>() {
        let (risk, answered) = risk::check(ctx, &token).await;
        let held = state.held.entry(token.clone()).or_default();
        if risk.blocks_flag() {
            tracing::info!(token, "blocked by the risk check");
            set_status(&mut *ctx.db.conn().await?, &token, "blocked").await?;
        } else if !answered && *held < RISK_RETRIES {
            *held += 1;
        } else if let Err(e) = flag(ctx, &token, tick).await {
            tracing::warn!(token, "flagging will be retried: {e:#}");
        }
    }
    Ok(())
}

pub async fn run(ctx: Ctx, mut ticks: broadcast::Receiver<Tick>) -> Result<()> {
    let mut state = State::default();
    let mut missed = true;
    loop {
        let mut tick = match ticks.recv().await {
            Ok(tick) => tick,
            Err(RecvError::Lagged(_)) => {
                missed = true;
                continue;
            }
            Err(RecvError::Closed) => bail!("tick channel closed"),
        };
        // Everything is computed from current state, so ticks that piled up are handled as one.
        loop {
            state.pending.append(&mut tick.touched.drain(..).collect());
            match ticks.try_recv() {
                Ok(next) => tick = next,
                Err(TryRecvError::Lagged(_)) => missed = true,
                Err(_) => break,
            }
        }
        if std::mem::take(&mut missed) {
            state.pending.extend(tracked_tokens(&ctx.db, tick.now).await?);
        }
        on_tick(&ctx, &tick, &mut state).await.context("filter")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chain::{constants::WOKB, rpc::Rpc},
        config::Config,
        db::testing::{dump, exec, get},
    };
    use serde_json::json;
    use sqlx::PgPool;
    use std::sync::Arc;
    use tokio::sync::watch;

    const NOW: i64 = 1_800_000_000;

    fn ctx(pool: PgPool) -> Ctx {
        let mut cfg = Config::from_env().unwrap();
        (cfg.min_liq, cfg.min_buyers, cfg.min_sellers, cfg.max_age_h, cfg.watch_liq) = (10_000.0, 40, 10, 6.0, 1_000.0);
        Ctx {
            cfg: Arc::new(cfg),
            db: Db::from(pool),
            // Nothing listens there: every lookup fails.
            rpc: Rpc::new(vec!["http://127.0.0.1:1".into()]),
            okb_usd: watch::channel(100.0).1,
        }
    }

    /// A V2 token with $20,000 liquidity at price 0.01, dev known.
    async fn add_token(ctx: &Ctx, token: &str, age: i64) {
        let first_liq_at = NOW - age;
        exec(
            &ctx.db,
            &format!(
                "INSERT INTO tokens (address, symbol, name, decimals, total_supply, first_liq_at, first_liq_tx, dev)
                 VALUES ('{token}', 'T', 'T', 18, '1000000000000000000000000', {first_liq_at}, 'liq', 'dev');
                 INSERT INTO pools (id, token, quote, quote_is_0, dex, created_block, reserve_quote, reserve_token)
                 VALUES ('pool-{token}', '{token}', '{WOKB}', true, 'uni_v2', 1, '100000000000000000000', '1000000000000000000000000')"
            ),
        )
        .await;
    }

    /// `count` swaps, by the wallets `wallet`0, `wallet`1 and so on.
    async fn add_swaps(ctx: &Ctx, token: &str, count: i64, is_buy: bool, wallet: &str) {
        let at = NOW - 60;
        exec(
            &ctx.db,
            &format!(
                "INSERT INTO swaps SELECT '{token}-{is_buy}-' || n, n, n, {at}, 'pool-{token}', '{token}', {is_buy}, 10, 0.01,
                   '{wallet}' || n, NULL, NULL FROM generate_series(0, {count} - 1) n"
            ),
        )
        .await;
    }

    async fn add_swap(ctx: &Ctx, token: &str, n: i64, is_buy: bool, wallet: Option<&str>) {
        let (at, wallet) = (NOW - 60, wallet.map_or("NULL".into(), |w| format!("'{w}'")));
        exec(
            &ctx.db,
            &format!(
                "INSERT INTO swaps VALUES ('{token}-{is_buy}-{n}', {n}, {n}, {at}, 'pool-{token}', '{token}', {is_buy}, 10, 0.01,
                   {wallet}, NULL, NULL)"
            ),
        )
        .await;
    }

    async fn add_wallets(ctx: &Ctx, token: &str, buyers: i64, sellers: i64) {
        add_swaps(ctx, token, buyers, true, "b").await;
        add_swaps(ctx, token, sellers, false, "s").await;
    }

    fn tick_at(now: i64) -> Tick {
        Tick { block: 1, now, caught_up: true, touched: vec![] }
    }

    #[sqlx::test]
    async fn a_flag_carries_the_time_of_its_price(pool: PgPool) {
        let ctx = ctx(pool);
        add_token(&ctx, "t", 3600).await;
        add_wallets(&ctx, "t", 40, 40).await;
        // The collector went 6 blocks further while wallets and risk were looked up.
        exec(&ctx.db, "INSERT INTO cursor VALUES (1, 7)").await;
        let mut late = tick_at(NOW);
        flag(&ctx, "t", &late).await.unwrap();
        assert_eq!(get::<i64>(&ctx.db, "SELECT at FROM flags").await, NOW + 6);

        // Six hours old by the time of the data, though not yet at the tick.
        exec(&ctx.db, "DELETE FROM flags; UPDATE tokens SET status = 'watching'").await;
        late.now = NOW - 3600 + 6 * 3600 - 3;
        flag(&ctx, "t", &late).await.unwrap();
        assert_eq!(flags(&ctx).await, 0);
    }

    /// One tick as on_tick does it, with a clean risk check.
    async fn tick(ctx: &Ctx, token: &str, now: i64) {
        refresh(ctx, token, now).await.unwrap();
        expire(ctx, now).await.unwrap();
        for t in candidates(ctx).await.unwrap() {
            flag(ctx, &t, &tick_at(now)).await.unwrap();
        }
    }

    async fn status(ctx: &Ctx, token: &str) -> String {
        get(&ctx.db, &format!("SELECT status FROM tokens WHERE address = '{token}'")).await
    }
    async fn flags(ctx: &Ctx) -> i64 {
        get(&ctx.db, "SELECT COUNT(*) FROM flags").await
    }
    /// swaps, buyers, sellers, wallets_complete, liquidity
    async fn stats(ctx: &Ctx, token: &str) -> (i64, i64, i64, bool, f64) {
        sqlx::query_as("SELECT swaps, buyers, sellers, wallets_complete, liquidity_usd FROM stats WHERE token = $1")
            .bind(token)
            .fetch_one(&mut *ctx.db.conn().await.unwrap())
            .await
            .unwrap()
    }

    #[sqlx::test]
    async fn flags_once(pool: PgPool) {
        let ctx = ctx(pool);
        add_token(&ctx, "t", 3600).await;
        add_wallets(&ctx, "t", 40, 10).await;
        tick(&ctx, "t", NOW).await;
        assert_eq!((status(&ctx, "t").await.as_str(), flags(&ctx).await), ("flagged", 1));
        let (at, price, peak, buyers, sellers): (i64, f64, f64, i64, i64) =
            sqlx::query_as("SELECT at, price_usd, peak_price, buyers, sellers FROM flags")
                .fetch_one(&mut *ctx.db.conn().await.unwrap())
                .await
                .unwrap();
        assert_eq!((at, buyers, sellers), (NOW, 40, 10));
        assert!((price - 0.01).abs() < 1e-9 && price == peak);
        tick(&ctx, "t", NOW + 5).await;
        flag(&ctx, "t", &tick_at(NOW + 10)).await.unwrap();
        assert_eq!(flags(&ctx).await, 1);
        // Never expired later either.
        tick(&ctx, "t", NOW + 7 * 3600).await;
        assert_eq!(status(&ctx, "t").await, "flagged");
    }

    /// The same two tokens with and without 1,000 boosts each: one that gets flagged, one that is a wallet short.
    #[sqlx::test]
    async fn boosts_change_no_stats_flags_or_record(pool: PgPool) {
        let ctx = ctx(pool);
        let mut results = vec![];
        for boosted in [false, true] {
            exec(&ctx.db, "TRUNCATE tokens, pools, swaps, stats, flags").await;
            for (token, buyers) in [("good", 40), ("short", 39)] {
                add_token(&ctx, token, 3600).await;
                add_wallets(&ctx, token, buyers, 10).await;
                if boosted {
                    let at = NOW - 60;
                    let sql = format!(
                        "INSERT INTO boosts VALUES ('{token}', 0, 1, {at}, '{token}', 'p', '1', 1000, 1000, {at} + 86400)"
                    );
                    exec(&ctx.db, &sql).await;
                }
                tick(&ctx, token, NOW).await;
            }
            assert_eq!(
                (status(&ctx, "good").await.as_str(), status(&ctx, "short").await.as_str()),
                ("flagged", "watching")
            );
            let mut rows = vec![];
            for now in [NOW + 120, NOW + 86_401] {
                crate::analysis::tracker::on_tick(&ctx, now).await.unwrap();
                rows.extend(dump(&ctx.db, &["tokens", "stats", "flags"]).await);
            }
            results.push(rows);
        }
        assert_eq!(results[0], results[1]);
    }

    #[sqlx::test]
    async fn not_enough_wallets(pool: PgPool) {
        let ctx = ctx(pool);
        // Honeypot-like: many buyers, nobody sells.
        add_token(&ctx, "honeypot", 3600).await;
        add_wallets(&ctx, "honeypot", 200, 0).await;
        // Only the dev sells.
        add_token(&ctx, "dev-only", 3600).await;
        add_wallets(&ctx, "dev-only", 200, 0).await;
        for n in 0..5 {
            add_swap(&ctx, "dev-only", n, false, Some("dev")).await;
        }
        // One wallet many times.
        add_token(&ctx, "wash", 3600).await;
        add_swaps(&ctx, "wash", 100, true, "w").await;
        add_swaps(&ctx, "wash", 100, false, "w").await;
        exec(&ctx.db, "UPDATE swaps SET wallet = 'w' WHERE token = 'wash'").await;
        // One seller short once the dev is left out.
        add_token(&ctx, "nine", 3600).await;
        add_wallets(&ctx, "nine", 40, 9).await;
        add_swap(&ctx, "nine", 99, false, Some("dev")).await;
        for t in ["honeypot", "dev-only", "wash", "nine"] {
            tick(&ctx, t, NOW).await;
            assert_eq!(status(&ctx, t).await, "watching", "{t}");
        }
        assert_eq!(flags(&ctx).await, 0);
        assert_eq!(stats(&ctx, "dev-only").await.2, 0);
        assert_eq!(stats(&ctx, "wash").await.1, 1);
        assert_eq!(stats(&ctx, "nine").await.2, 9);
    }

    #[sqlx::test]
    async fn too_old(pool: PgPool) {
        let ctx = ctx(pool);
        add_token(&ctx, "t", 6 * 3600 + 1).await;
        add_wallets(&ctx, "t", 40, 10).await;
        tick(&ctx, "t", NOW).await;
        assert_eq!((status(&ctx, "t").await.as_str(), flags(&ctx).await), ("expired", 0));
        assert_eq!(stats(&ctx, "t").await.1, 40);
        // Over a day: no stats at all.
        add_token(&ctx, "old", DAY + 1).await;
        assert!(refresh(&ctx, "old", NOW).await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn not_caught_up(pool: PgPool) {
        let ctx = ctx(pool);
        add_token(&ctx, "t", 3600).await;
        add_wallets(&ctx, "t", 40, 10).await;
        let mut state = State::default();
        state.pending.insert("t".into());
        on_tick(&ctx, &Tick { block: 1, now: NOW, caught_up: false, touched: vec![] }, &mut state).await.unwrap();
        assert_eq!(stats(&ctx, "t").await.1, 40);
        assert_eq!((status(&ctx, "t").await.as_str(), flags(&ctx).await), ("watching", 0));
    }

    #[sqlx::test]
    async fn rug_before_flagging(pool: PgPool) {
        let ctx = ctx(pool);
        add_token(&ctx, "t", 3600).await;
        add_wallets(&ctx, "t", 40, 10).await;
        refresh(&ctx, "t", NOW).await.unwrap();
        assert_eq!(candidates(&ctx).await.unwrap(), ["t"]);
        exec(&ctx.db, "UPDATE pools SET reserve_quote = '0'").await;
        flag(&ctx, "t", &tick_at(NOW)).await.unwrap();
        assert_eq!(flags(&ctx).await, 0);
        assert_eq!(stats(&ctx, "t").await.4, 0.0);
        assert!(candidates(&ctx).await.unwrap().is_empty());
    }

    #[sqlx::test]
    async fn unknown_wallets_and_dev(pool: PgPool) {
        let ctx = ctx(pool);
        add_token(&ctx, "t", 3600).await;
        add_wallets(&ctx, "t", 40, 10).await;
        add_swap(&ctx, "t", 100, true, None).await;
        refresh(&ctx, "t", NOW).await.unwrap();
        let (swaps, buyers, sellers, complete, _) = stats(&ctx, "t").await;
        assert_eq!((swaps, buyers, sellers, complete), (51, 40, 10, false));
        // Without the dev the seller count could be one too high, so it is not given.
        exec(&ctx.db, "UPDATE tokens SET dev = NULL").await;
        refresh(&ctx, "t", NOW).await.unwrap();
        assert_eq!(stats(&ctx, "t").await.2, 0);
    }

    #[sqlx::test]
    async fn restart_finds_changes_without_a_swap(pool: PgPool) {
        let ctx = ctx(pool);
        add_token(&ctx, "t", 60).await;
        refresh(&ctx, "t", NOW).await.unwrap();
        exec(&ctx.db, "UPDATE pools SET reserve_quote = '0', reserve_token = '0'").await;
        for token in tracked_tokens(&ctx.db, NOW + 5).await.unwrap() {
            refresh(&ctx, &token, NOW + 5).await.unwrap();
        }
        let left: f64 = get(&ctx.db, "SELECT liquidity_usd FROM stats").await;
        assert_eq!(left, 0.0);
    }

    #[sqlx::test]
    async fn a_flagged_token_is_followed_until_its_result_is_final(pool: PgPool) {
        let ctx = ctx(pool);
        add_token(&ctx, "t", DAY + 100).await;
        assert!(refresh(&ctx, "t", NOW).await.unwrap().is_none());
        let at = NOW - 3600;
        exec(
            &ctx.db,
            &format!(
                "INSERT INTO flags (token, at, price_usd, mcap_usd, liquidity_usd, buyers, sellers, peak_price)
                 VALUES ('t', {at}, 1, 1, 1, 1, 1, 1)"
            ),
        )
        .await;
        assert!(refresh(&ctx, "t", NOW).await.unwrap().is_some());
        exec(&ctx.db, &format!("UPDATE flags SET final_at = {NOW}")).await;
        assert!(refresh(&ctx, "t", NOW).await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn imported_tokens_are_followed_but_never_flagged(pool: PgPool) {
        let ctx = ctx(pool);
        add_token(&ctx, "t", 3600).await;
        add_wallets(&ctx, "t", 40, 10).await;
        let old = NOW - DAY - 1;
        exec(
            &ctx.db,
            &format!(
                "INSERT INTO swaps VALUES ('old', 1, 1, {old}, 'pool-t', 't', true, 10, 0.01, 'w', NULL, NULL);
                 UPDATE tokens SET status = 'imported', first_liq_at = 0, viewed_at = {NOW}"
            ),
        )
        .await;
        let mut state = State::default();
        state.checked.insert("t".into());
        state.pending.extend(tracked_tokens(&ctx.db, NOW).await.unwrap());
        on_tick(&ctx, &tick_at(NOW), &mut state).await.unwrap();
        // Passes every limit; only the last 24 h count.
        assert_eq!(stats(&ctx, "t").await.0, 50);
        assert_eq!(get::<f64>(&ctx.db, "SELECT volume_usd FROM stats").await, 500.0);
        assert_eq!((status(&ctx, "t").await.as_str(), flags(&ctx).await), ("imported", 0));
        // The day moves on without a trade.
        assert_eq!(v3_tokens(&ctx, NOW).await.unwrap(), ["t"]);
        exec(&ctx.db, "UPDATE tokens SET viewed_at = NULL").await;
        assert!(
            tracked_tokens(&ctx.db, NOW).await.unwrap().is_empty() && v3_tokens(&ctx, NOW).await.unwrap().is_empty()
        );
    }

    #[tokio::test]
    async fn short_answers_are_not_a_zero_balance() {
        assert_eq!(word(&Some(json!("0x"))), None);
        assert_eq!(word(&Some(json!("0x05"))), None);
        assert_eq!(word(&Some(json!(format!("0x{:064x}", 5)))), Some(U256::from(5)));
    }

    /// Answers eth_getTransactionByHash with from = "0x" + the last 40 digits of the hash, except for `missing`.
    fn fake_rpc(missing: String) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use serde_json::{Value, json};
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (mut buf, mut part) = (vec![], [0; 4096]);
                let body = loop {
                    let n = stream.read(&mut part).unwrap();
                    assert!(n > 0);
                    buf.extend(&part[..n]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some(at) = text.find("\r\n\r\n")
                        && let Ok(v) = serde_json::from_str::<Value>(&text[at + 4..])
                    {
                        break v;
                    }
                };
                let answer = |q: &Value| {
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let hash = q["params"][0].as_str().unwrap();
                    let tx = (hash != missing).then(|| json!({ "hash": hash, "from": format!("0x{}", &hash[26..]) }));
                    json!({ "jsonrpc": "2.0", "id": q["id"], "result": tx })
                };
                let reply = match &body {
                    Value::Array(qs) => Value::Array(qs.iter().map(answer).collect()),
                    q => answer(q),
                }
                .to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        });
        (url, calls)
    }

    #[sqlx::test]
    async fn lookups_are_bounded_and_shared(pool: PgPool) {
        let hash = |n: i64| format!("0x{n:064x}");
        let mut ctx = ctx(pool);
        for (t, first, count) in [("hot", 1000, 200), ("small", 2000, 12)] {
            add_token(&ctx, t, 3600).await;
            let (at, last) = (NOW - 60, first + count - 1);
            exec(
                &ctx.db,
                &format!(
                    "UPDATE tokens SET dev = NULL, first_liq_tx = '{}' WHERE address = '{t}';
                     INSERT INTO swaps SELECT '0x' || lpad(to_hex(n), 64, '0'), 1, n, {at}, 'p', '{t}', true, 10, 0.01, NULL, NULL, NULL
                     FROM generate_series({first}, {last}) n",
                    hash(first)
                ),
            )
            .await;
            refresh(&ctx, t, NOW).await.unwrap();
        }
        let (url, calls) = fake_rpc(hash(2005));
        ctx.rpc = Rpc::new(vec![url]);
        let mut last = String::new();
        look_up(&ctx, NOW, &mut last).await.unwrap();
        assert!(calls.load(std::sync::atomic::Ordering::SeqCst) <= LOOKUPS_PER_TICK);
        // The hot token does not take everything; an unavailable sender only holds back its own token.
        let small = stats(&ctx, "small").await;
        assert!(small.1 >= 8 && !small.3, "{small:?}");
        assert!((130..=140).contains(&stats(&ctx, "hot").await.1), "{:?}", stats(&ctx, "hot").await);
        for _ in 0..2 {
            look_up(&ctx, NOW, &mut last).await.unwrap();
        }
        assert_eq!(stats(&ctx, "hot").await.1, 200);
        assert!(stats(&ctx, "hot").await.3);
        assert_eq!((stats(&ctx, "small").await.1, stats(&ctx, "small").await.3), (11, false));
        // The sender shows up later.
        ctx.rpc = Rpc::new(vec![fake_rpc(String::new()).0]);
        look_up(&ctx, NOW, &mut last).await.unwrap();
        assert_eq!((stats(&ctx, "small").await.1, stats(&ctx, "small").await.3), (12, true));
    }

    #[sqlx::test]
    async fn failed_lookup_changes_nothing(pool: PgPool) {
        let ctx = ctx(pool);
        add_token(&ctx, "t", 3600).await;
        add_wallets(&ctx, "t", 39, 10).await;
        add_swap(&ctx, "t", 100, true, None).await;
        refresh(&ctx, "t", NOW).await.unwrap();
        look_up(&ctx, NOW, &mut String::new()).await.unwrap();
        let (_, buyers, sellers, complete, _) = stats(&ctx, "t").await;
        assert_eq!((buyers, sellers, complete), (39, 10, false));
        assert!(candidates(&ctx).await.unwrap().is_empty());
    }
}

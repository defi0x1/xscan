use crate::{
    Ctx,
    constants::{NATIVE, POTATO_V2_FACTORY, QUOTES, Quote, UNI_V2_FACTORY, UNI_V3_FACTORY},
    db::Db,
    enrich, market,
    rpc::call_at,
    types::{Dex, Market, Tick},
};
use alloy_primitives::{U256, hex};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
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

pub(crate) struct Counts {
    swaps: u32,
    buys: u32,
    buyers: u32,
    sellers: u32,
    complete: bool,
}

/// Swaps from `since` on, and the distinct wallets known so far. Sellers stay 0 until the dev is known, because the dev must not be counted.
fn counts(c: &Connection, token: &str, since: i64) -> Result<Counts> {
    let dev: Option<String> =
        c.query_row("SELECT dev FROM tokens WHERE address = ?1", [token], |r| r.get(0)).optional()?.flatten();
    Ok(c.prepare_cached(
        "SELECT COUNT(*), COUNT(DISTINCT CASE WHEN is_buy = 1 THEN wallet END),
                COUNT(DISTINCT CASE WHEN is_buy = 0 AND wallet <> ?2 THEN wallet END),
                COUNT(*) = COUNT(wallet) AND ?2 IS NOT NULL, TOTAL(is_buy)
         FROM swaps WHERE token = ?1 AND at >= ?3",
    )?
    .query_row(params![token, dev, since], |r| {
        Ok(Counts { swaps: r.get(0)?, buyers: r.get(1)?, sellers: r.get(2)?, complete: r.get(3)?, buys: r.get::<_, f64>(4)? as u32 })
    })?)
}

/// A day from the first liquidity, for flagged tokens until their result is final, and imported ones while someone looks.
const TRACKED: &str = "(t.first_liq_at >= ?1 OR (t.status = 'imported' AND t.viewed_at IS NOT NULL) OR EXISTS (SELECT 1 FROM flags f WHERE f.token = t.address AND f.final_at IS NULL))";

/// Rewrite the stats row from current state. None when the token has no price or is no longer tracked.
pub(crate) async fn refresh(ctx: &Ctx, token: &str, now: i64) -> Result<Option<(Market, Counts)>> {
    let imported: Option<bool> = ctx.db.with(|c| {
        let sql = format!("SELECT t.status = 'imported' FROM tokens t WHERE t.address = ?2 AND {TRACKED}");
        Ok(c.prepare_cached(&sql)?.query_row(params![now - DAY, token], |r| r.get(0)).optional()?)
    })?;
    let Some(imported) = imported else { return Ok(None) };
    // The others are younger than a day, or flagged and shown since their start.
    let since = if imported { now - DAY } else { 0 };
    let Some(m) = market::token_market(ctx, token).await? else {
        // A drained pool has no price any more; the old liquidity must not stay on show.
        ctx.db.with(|c| {
            Ok(c.execute("UPDATE stats SET liquidity_usd = 0, at = ?2 WHERE token = ?1", params![token, now])?)
        })?;
        return Ok(None);
    };
    let volume = market::volume_usd(&ctx.db, token, since)?;
    ctx.db.with(|c| {
        let n = counts(c, token, since)?;
        c.execute(
            "INSERT OR REPLACE INTO stats (token, at, main_pool, dex, price_usd, mcap_usd, liquidity_usd, volume_usd,
                                           swaps, buys, buyers, sellers, wallets_complete)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                token,
                now,
                m.main_pool,
                m.dex.as_str(),
                m.price_usd,
                m.mcap_usd,
                m.liquidity_usd,
                volume,
                n.swaps,
                n.buys,
                n.buyers,
                n.sellers,
                n.complete
            ],
        )?;
        Ok(Some((m, n)))
    })
}

/// After a restart or lag. All of them, because liquidity can also change without a swap.
fn tracked_tokens(db: &Db, now: i64) -> Result<Vec<String>> {
    db.with(|c| {
        let mut st = c.prepare(&format!("SELECT t.address FROM tokens t WHERE {TRACKED}"))?;
        Ok(st.query_map([now - DAY], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    })
}

/// Look up the dev and the next `limit` unknown wallets of `token` in chain order.
/// Returns how many calls were made, and whether to go on: not when nothing is left or a sender is not available yet.
async fn fill_wallets(ctx: &Ctx, token: &str, limit: usize) -> Result<(usize, bool)> {
    let (dev_tx, mut txs) = ctx.db.with(|c| {
        let dev_tx: Option<String> = c
            .query_row("SELECT first_liq_tx FROM tokens WHERE address = ?1 AND dev IS NULL", [token], |r| r.get(0))
            .optional()?
            .flatten();
        let mut st = c.prepare_cached(
            "SELECT tx FROM swaps WHERE token = ?1 AND wallet IS NULL
             GROUP BY tx ORDER BY MIN(block), MIN(log_index) LIMIT ?2",
        )?;
        let limit = limit - usize::from(dev_tx.is_some());
        let txs =
            st.query_map(params![token, limit as i64], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok((dev_tx, txs))
    })?;
    txs.extend(dev_tx.clone());
    if txs.is_empty() {
        return Ok((0, false));
    }
    let senders = ctx.rpc.senders(&txs).await?;
    ctx.db.with(|c| {
        let t = c.transaction()?;
        for (tx, wallet) in txs.iter().zip(&senders) {
            let Some(wallet) = wallet else { continue };
            t.execute("UPDATE swaps SET wallet = ?2 WHERE tx = ?1", params![tx, wallet])?;
            if dev_tx.as_ref() == Some(tx) {
                t.execute("UPDATE tokens SET dev = ?2 WHERE address = ?1", params![token, wallet])?;
            }
        }
        let n = counts(&t, token, 0)?;
        t.execute(
            "UPDATE stats SET swaps = ?2, buyers = ?3, sellers = ?4, wallets_complete = ?5, buys = ?6 WHERE token = ?1",
            params![token, n.swaps, n.buyers, n.sellers, n.complete, n.buys],
        )?;
        Ok(t.commit()?)
    })?;
    Ok((txs.len(), senders.iter().all(Option::is_some)))
}

/// Spend this tick's lookups, one chunk per token in turn. `last` is the token served last, on this tick or an earlier one.
async fn look_up(ctx: &Ctx, now: i64, last: &mut String) -> Result<()> {
    let mut tokens: Vec<String> = ctx.db.with(|c| {
        let mut st = c.prepare_cached(
            "SELECT s.token FROM stats s JOIN tokens t ON t.address = s.token
             WHERE s.wallets_complete = 0 AND t.first_liq_at >= ?1 AND (s.liquidity_usd >= ?2 OR t.status = 'flagged')
             ORDER BY s.token <= ?3, s.token",
        )?;
        Ok(st
            .query_map(params![now - DAY, ctx.cfg.watch_liq, *last], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    })?;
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
    let mut unknown = vec![];
    for (q, _, pool) in factory_pools(ctx, token, block).await? {
        let known = ctx.db.with(|c| {
            Ok(c.query_row("SELECT 1 FROM pools WHERE id = ?1", [&pool], |_| Ok(())).optional()?.is_some())
        })?;
        if !known {
            unknown.push((q, pool));
        }
    }
    let balances = unknown.iter().map(|(q, pool)| call_at(q.address, &format!("0x70a08231{}", pad(pool)), block)).collect();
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
    let tokens: Vec<String> = ctx.db.with(|c| {
        let mut st = c.prepare_cached(
            "SELECT s.token FROM stats s JOIN tokens t ON t.address = s.token
             WHERE t.status <> 'flagged' AND t.first_liq_at >= ?1 ORDER BY s.liquidity_usd DESC",
        )?;
        Ok(st.query_map([tick.now - DAY], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    })?;
    let todo: Vec<_> = tokens.into_iter().filter(|t| !checked.contains(t)).take(AGE_CHECKS_PER_TICK).collect();
    for token in todo {
        match has_older_pool(ctx, &token, tick.block).await {
            Ok(old) => {
                if old {
                    tracing::info!(token, "not new: it has an older pool");
                    ctx.db.with(|c| {
                        let t = c.transaction()?;
                        t.execute("UPDATE tokens SET status = 'expired', first_liq_at = 0 WHERE address = ?1", [&token])?;
                        t.execute("DELETE FROM stats WHERE token = ?1", [&token])?;
                        Ok(t.commit()?)
                    })?;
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
fn v3_tokens(ctx: &Ctx, now: i64) -> Result<Vec<String>> {
    ctx.db.with(|c| {
        let mut st = c.prepare_cached(&format!(
            "SELECT DISTINCT t.address FROM tokens t JOIN pools p ON p.token = t.address JOIN stats s ON s.token = t.address
             WHERE ((p.dex = 'uni_v3' AND s.liquidity_usd >= ?2) OR t.status = 'imported') AND {TRACKED}"
        ))?;
        Ok(st.query_map(params![now - DAY, ctx.cfg.watch_liq], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    })
}

fn set_status(c: &Connection, token: &str, status: &str) -> Result<bool> {
    let sql = "UPDATE tokens SET status = ?2 WHERE address = ?1 AND status = 'watching'";
    Ok(c.execute(sql, params![token, status])? == 1)
}

fn candidates(ctx: &Ctx) -> Result<Vec<String>> {
    let cfg = &ctx.cfg;
    ctx.db.with(|c| {
        let mut st = c.prepare_cached(
            "SELECT s.token FROM stats s JOIN tokens t ON t.address = s.token
             WHERE t.status = 'watching' AND s.liquidity_usd >= ?1 AND s.buyers >= ?2 AND s.sellers >= ?3",
        )?;
        Ok(st
            .query_map(params![cfg.min_liq, cfg.min_buyers, cfg.min_sellers], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    })
}

/// Flag a token that passed the risk check, on numbers read again: stats may be older than a rug pull.
async fn flag(ctx: &Ctx, token: &str, tick: &Tick) -> Result<()> {
    let cfg = &ctx.cfg;
    let Some((m, n)) = refresh(ctx, token, tick.now).await? else { return Ok(()) };
    // The collector has moved on since the tick, and the price just read may come from those later blocks (1 s each).
    // An earlier time would let trades from before the flag count towards its peak.
    let (now, first_liq_at): (i64, i64) = ctx.db.with(|c| {
        let block: i64 = c.query_row("SELECT block FROM cursor", [], |r| r.get(0)).optional()?.unwrap_or(0);
        let first = c.query_row("SELECT first_liq_at FROM tokens WHERE address = ?1", [token], |r| r.get(0))?;
        Ok((tick.now + (block - tick.block as i64).max(0), first))
    })?;
    if (now - first_liq_at) as f64 > cfg.max_age_h * 3600.0 {
        return Ok(());
    }
    if m.liquidity_usd < cfg.min_liq || n.buyers < cfg.min_buyers || n.sellers < cfg.min_sellers {
        return Ok(());
    }
    ctx.db.with(|c| {
        let t = c.transaction()?;
        if set_status(&t, token, "flagged")? {
            t.execute(
                "INSERT INTO flags (token, at, price_usd, mcap_usd, liquidity_usd, buyers, sellers, peak_price)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?3)",
                params![token, now, m.price_usd, m.mcap_usd, m.liquidity_usd, n.buyers, n.sellers],
            )?;
            tracing::info!(token, liquidity = m.liquidity_usd, "flagged");
        }
        Ok(t.commit()?)
    })
}

fn expire(ctx: &Ctx, now: i64) -> Result<()> {
    let oldest = now as f64 - ctx.cfg.max_age_h * 3600.0;
    ctx.db.with(|c| {
        c.execute("UPDATE tokens SET status = 'expired' WHERE status = 'watching' AND first_liq_at < ?1", [oldest])?;
        Ok(())
    })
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
        state.pending.extend(v3_tokens(ctx, now)?);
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
    expire(ctx, now)?;
    for token in candidates(ctx)?.into_iter().filter(|t| state.checked.contains(t)).collect::<Vec<_>>() {
        let (risk, answered) = enrich::check(ctx, &token).await;
        let held = state.held.entry(token.clone()).or_default();
        if risk.blocks_flag() {
            tracing::info!(token, "blocked by the risk check");
            ctx.db.with(|c| set_status(c, &token, "blocked"))?;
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
            state.pending.extend(tracked_tokens(&ctx.db, tick.now)?);
        }
        on_tick(&ctx, &tick, &mut state).await.context("filter")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, constants::WOKB, rpc::Rpc};
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::watch;

    const NOW: i64 = 1_800_000_000;

    fn ctx() -> Ctx {
        let mut cfg = Config::from_env().unwrap();
        (cfg.min_liq, cfg.min_buyers, cfg.min_sellers, cfg.max_age_h, cfg.watch_liq) = (10_000.0, 40, 10, 6.0, 1_000.0);
        Ctx {
            cfg: Arc::new(cfg),
            db: Db::memory(),
            // Nothing listens there: every lookup fails.
            rpc: Rpc::new(vec!["http://127.0.0.1:1".into()]),
            okb_usd: watch::channel(100.0).1,
        }
    }

    /// A V2 token with $20,000 liquidity at price 0.01, dev known.
    fn add_token(ctx: &Ctx, token: &str, age: i64) {
        ctx.db
            .with(|c| {
                c.execute(
                    "INSERT INTO tokens (address, symbol, name, decimals, total_supply, first_liq_at, first_liq_tx, dev)
                     VALUES (?1, 'T', 'T', 18, '1000000000000000000000000', ?2, 'liq', 'dev')",
                    params![token, NOW - age],
                )?;
                c.execute(
                    "INSERT INTO pools (id, token, quote, quote_is_0, dex, created_block, reserve_quote, reserve_token)
                     VALUES ('pool-' || ?1, ?1, ?2, 1, 'uni_v2', 1, '100000000000000000000', '1000000000000000000000000')",
                    params![token, WOKB],
                )?;
                Ok(())
            })
            .unwrap();
    }

    fn add_swap(ctx: &Ctx, token: &str, n: i64, is_buy: bool, wallet: Option<&str>) {
        ctx.db
            .with(|c| {
                Ok(c.execute(
                    "INSERT INTO swaps VALUES (?1, ?2, ?2, ?3, 'pool-' || ?4, ?4, ?5, 10, 0.01, ?6, NULL, NULL)",
                    params![format!("{token}-{is_buy}-{n}"), n, NOW - 60, token, is_buy, wallet],
                )?)
            })
            .unwrap();
    }

    fn add_wallets(ctx: &Ctx, token: &str, buyers: i64, sellers: i64) {
        (0..buyers).for_each(|n| add_swap(ctx, token, n, true, Some(&format!("b{n}"))));
        (0..sellers).for_each(|n| add_swap(ctx, token, n, false, Some(&format!("s{n}"))));
    }

    fn tick_at(now: i64) -> Tick {
        Tick { block: 1, now, caught_up: true, touched: vec![] }
    }

    #[tokio::test]
    async fn a_flag_carries_the_time_of_its_price() {
        let ctx = ctx();
        add_token(&ctx, "t", 3600);
        for n in 0..40 {
            add_swap(&ctx, "t", n, true, Some(&format!("b{n}")));
            add_swap(&ctx, "t", n, false, Some(&format!("s{n}")));
        }
        // The collector went 6 blocks further while wallets and risk were looked up.
        ctx.db.with(|c| Ok(c.execute("INSERT INTO cursor VALUES (1, 7)", [])?)).unwrap();
        let mut late = tick_at(NOW);
        flag(&ctx, "t", &late).await.unwrap();
        let at = |c: &mut Connection| Ok(c.query_row("SELECT at FROM flags", [], |r| r.get::<_, i64>(0)).optional()?);
        assert_eq!(ctx.db.with(at).unwrap(), Some(NOW + 6));

        // Six hours old by the time of the data, though not yet at the tick.
        ctx.db.with(|c| Ok(c.execute_batch("DELETE FROM flags; UPDATE tokens SET status = 'watching'")?)).unwrap();
        late.now = NOW - 3600 + 6 * 3600 - 3;
        flag(&ctx, "t", &late).await.unwrap();
        assert_eq!(ctx.db.with(at).unwrap(), None);
    }

    /// One tick as on_tick does it, with a clean risk check.
    async fn tick(ctx: &Ctx, token: &str, now: i64) {
        refresh(ctx, token, now).await.unwrap();
        expire(ctx, now).unwrap();
        for t in candidates(ctx).unwrap() {
            flag(ctx, &t, &tick_at(now)).await.unwrap();
        }
    }

    fn status(ctx: &Ctx, token: &str) -> String {
        ctx.db
            .with(|c| Ok(c.query_row("SELECT status FROM tokens WHERE address = ?1", [token], |r| r.get(0))?))
            .unwrap()
    }
    fn flags(ctx: &Ctx) -> u32 {
        ctx.db.with(|c| Ok(c.query_row("SELECT COUNT(*) FROM flags", [], |r| r.get(0))?)).unwrap()
    }
    /// swaps, buyers, sellers, wallets_complete, liquidity
    fn stats(ctx: &Ctx, token: &str) -> (u32, u32, u32, bool, f64) {
        ctx.db
            .with(|c| {
                Ok(c.query_row(
                    "SELECT swaps, buyers, sellers, wallets_complete, liquidity_usd FROM stats WHERE token = ?1",
                    [token],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )?)
            })
            .unwrap()
    }

    #[tokio::test]
    async fn flags_once() {
        let ctx = ctx();
        add_token(&ctx, "t", 3600);
        add_wallets(&ctx, "t", 40, 10);
        tick(&ctx, "t", NOW).await;
        assert_eq!((status(&ctx, "t").as_str(), flags(&ctx)), ("flagged", 1));
        let (at, price, peak, buyers, sellers): (i64, f64, f64, u32, u32) = ctx
            .db
            .with(|c| {
                Ok(c.query_row("SELECT at, price_usd, peak_price, buyers, sellers FROM flags", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?)
            })
            .unwrap();
        assert_eq!((at, buyers, sellers), (NOW, 40, 10));
        assert!((price - 0.01).abs() < 1e-9 && price == peak);
        tick(&ctx, "t", NOW + 5).await;
        flag(&ctx, "t", &tick_at(NOW + 10)).await.unwrap();
        assert_eq!(flags(&ctx), 1);
        // Never expired later either.
        tick(&ctx, "t", NOW + 7 * 3600).await;
        assert_eq!(status(&ctx, "t"), "flagged");
    }

    /// The same two tokens with and without 1,000 boosts each: one that gets flagged, one that is a wallet short.
    #[tokio::test]
    async fn boosts_change_no_stats_flags_or_record() {
        let mut results = vec![];
        for boosted in [false, true] {
            let ctx = ctx();
            for (token, buyers) in [("good", 40), ("short", 39)] {
                add_token(&ctx, token, 3600);
                add_wallets(&ctx, token, buyers, 10);
                if boosted {
                    let sql = "INSERT INTO boosts VALUES (?1, 0, 1, ?2, ?1, 'p', '1', 1000, 1000, ?2 + 86400)";
                    ctx.db.with(|c| Ok(c.execute(sql, params![token, NOW - 60])?)).unwrap();
                }
                tick(&ctx, token, NOW).await;
            }
            assert_eq!((status(&ctx, "good").as_str(), status(&ctx, "short").as_str()), ("flagged", "watching"));
            let mut rows = vec![];
            for now in [NOW + 120, NOW + 86_401] {
                crate::tracker::on_tick(&ctx, now).await.unwrap();
                for table in ["tokens", "stats", "flags"] {
                    ctx.db
                        .with(|c| {
                            let mut st = c.prepare(&format!("SELECT * FROM {table} ORDER BY 1"))?;
                            let columns = st.column_count();
                            let mut found = st.query([])?;
                            while let Some(r) = found.next()? {
                                for i in 0..columns {
                                    rows.push(format!("{:?}", r.get_ref(i)?));
                                }
                            }
                            Ok(())
                        })
                        .unwrap();
                }
            }
            results.push(rows);
        }
        assert_eq!(results[0], results[1]);
    }

    #[tokio::test]
    async fn not_enough_wallets() {
        let ctx = ctx();
        // Honeypot-like: many buyers, nobody sells.
        add_token(&ctx, "honeypot", 3600);
        add_wallets(&ctx, "honeypot", 200, 0);
        // Only the dev sells.
        add_token(&ctx, "dev-only", 3600);
        add_wallets(&ctx, "dev-only", 200, 0);
        (0..50).for_each(|n| add_swap(&ctx, "dev-only", n, false, Some("dev")));
        // One wallet many times.
        add_token(&ctx, "wash", 3600);
        (0..200).for_each(|n| add_swap(&ctx, "wash", n, n % 2 == 0, Some("w")));
        // One seller short once the dev is left out.
        add_token(&ctx, "nine", 3600);
        add_wallets(&ctx, "nine", 40, 9);
        add_swap(&ctx, "nine", 99, false, Some("dev"));
        for t in ["honeypot", "dev-only", "wash", "nine"] {
            tick(&ctx, t, NOW).await;
            assert_eq!(status(&ctx, t), "watching", "{t}");
        }
        assert_eq!(flags(&ctx), 0);
        assert_eq!(stats(&ctx, "dev-only").2, 0);
        assert_eq!(stats(&ctx, "wash").1, 1);
        assert_eq!(stats(&ctx, "nine").2, 9);
    }

    #[tokio::test]
    async fn too_old() {
        let ctx = ctx();
        add_token(&ctx, "t", 6 * 3600 + 1);
        add_wallets(&ctx, "t", 40, 10);
        tick(&ctx, "t", NOW).await;
        assert_eq!((status(&ctx, "t").as_str(), flags(&ctx)), ("expired", 0));
        assert_eq!(stats(&ctx, "t").1, 40);
        // Over a day: no stats at all.
        add_token(&ctx, "old", DAY + 1);
        assert!(refresh(&ctx, "old", NOW).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn not_caught_up() {
        let ctx = ctx();
        add_token(&ctx, "t", 3600);
        add_wallets(&ctx, "t", 40, 10);
        let mut state = State::default();
        state.pending.insert("t".into());
        on_tick(&ctx, &Tick { block: 1, now: NOW, caught_up: false, touched: vec![] }, &mut state).await.unwrap();
        assert_eq!(stats(&ctx, "t").1, 40);
        assert_eq!((status(&ctx, "t").as_str(), flags(&ctx)), ("watching", 0));
    }

    #[tokio::test]
    async fn rug_before_flagging() {
        let ctx = ctx();
        add_token(&ctx, "t", 3600);
        add_wallets(&ctx, "t", 40, 10);
        refresh(&ctx, "t", NOW).await.unwrap();
        assert_eq!(candidates(&ctx).unwrap(), ["t"]);
        ctx.db.with(|c| Ok(c.execute("UPDATE pools SET reserve_quote = '0'", [])?)).unwrap();
        flag(&ctx, "t", &tick_at(NOW)).await.unwrap();
        assert_eq!(flags(&ctx), 0);
        assert_eq!(stats(&ctx, "t").4, 0.0);
        assert!(candidates(&ctx).unwrap().is_empty());
    }

    #[tokio::test]
    async fn unknown_wallets_and_dev() {
        let ctx = ctx();
        add_token(&ctx, "t", 3600);
        add_wallets(&ctx, "t", 40, 10);
        add_swap(&ctx, "t", 100, true, None);
        refresh(&ctx, "t", NOW).await.unwrap();
        let (swaps, buyers, sellers, complete, _) = stats(&ctx, "t");
        assert_eq!((swaps, buyers, sellers, complete), (51, 40, 10, false));
        // Without the dev the seller count could be one too high, so it is not given.
        ctx.db.with(|c| Ok(c.execute("UPDATE tokens SET dev = NULL", [])?)).unwrap();
        refresh(&ctx, "t", NOW).await.unwrap();
        assert_eq!(stats(&ctx, "t").2, 0);
    }

    #[tokio::test]
    async fn restart_finds_changes_without_a_swap() {
        let ctx = ctx();
        add_token(&ctx, "t", 60);
        refresh(&ctx, "t", NOW).await.unwrap();
        ctx.db.with(|c| Ok(c.execute("UPDATE pools SET reserve_quote = '0', reserve_token = '0'", [])?)).unwrap();
        for token in tracked_tokens(&ctx.db, NOW + 5).unwrap() {
            refresh(&ctx, &token, NOW + 5).await.unwrap();
        }
        let left: f64 =
            ctx.db.with(|c| Ok(c.query_row("SELECT liquidity_usd FROM stats", [], |r| r.get(0))?)).unwrap();
        assert_eq!(left, 0.0);
    }

    #[tokio::test]
    async fn a_flagged_token_is_followed_until_its_result_is_final() {
        let ctx = ctx();
        add_token(&ctx, "t", DAY + 100);
        assert!(refresh(&ctx, "t", NOW).await.unwrap().is_none());
        let flag = "INSERT INTO flags (token, at, price_usd, mcap_usd, liquidity_usd, buyers, sellers, peak_price)
                    VALUES ('t', ?1, 1, 1, 1, 1, 1, 1)";
        ctx.db.with(|c| Ok(c.execute(flag, [NOW - 3600])?)).unwrap();
        assert!(refresh(&ctx, "t", NOW).await.unwrap().is_some());
        ctx.db.with(|c| Ok(c.execute("UPDATE flags SET final_at = ?1", [NOW])?)).unwrap();
        assert!(refresh(&ctx, "t", NOW).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn imported_tokens_are_followed_but_never_flagged() {
        let ctx = ctx();
        add_token(&ctx, "t", 3600);
        add_wallets(&ctx, "t", 40, 10);
        let old = "INSERT INTO swaps VALUES ('old', 1, 1, ?1, 'pool-t', 't', 1, 10, 0.01, 'w', NULL, NULL)";
        ctx.db.with(|c| Ok(c.execute(old, [NOW - DAY - 1])?)).unwrap();
        let imported = "UPDATE tokens SET status = 'imported', first_liq_at = 0, viewed_at = ?1";
        ctx.db.with(|c| Ok(c.execute(imported, [NOW])?)).unwrap();
        let mut state = State::default();
        state.checked.insert("t".into());
        state.pending.extend(tracked_tokens(&ctx.db, NOW).unwrap());
        on_tick(&ctx, &tick_at(NOW), &mut state).await.unwrap();
        // Passes every limit; only the last 24 h count.
        assert_eq!(stats(&ctx, "t").0, 50);
        let volume = |c: &mut Connection| Ok(c.query_row("SELECT volume_usd FROM stats", [], |r| r.get::<_, f64>(0))?);
        assert_eq!(ctx.db.with(volume).unwrap(), 500.0);
        assert_eq!((status(&ctx, "t").as_str(), flags(&ctx)), ("imported", 0));
        // The day moves on without a trade.
        assert_eq!(v3_tokens(&ctx, NOW).unwrap(), ["t"]);
        ctx.db.with(|c| Ok(c.execute("UPDATE tokens SET viewed_at = NULL", [])?)).unwrap();
        assert!(tracked_tokens(&ctx.db, NOW).unwrap().is_empty() && v3_tokens(&ctx, NOW).unwrap().is_empty());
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

    #[tokio::test]
    async fn lookups_are_bounded_and_shared() {
        let hash = |n: i64| format!("0x{n:064x}");
        let mut ctx = ctx();
        for (t, first, count) in [("hot", 1000, 200), ("small", 2000, 12)] {
            add_token(&ctx, t, 3600);
            ctx.db
                .with(|c| {
                    c.execute(
                        "UPDATE tokens SET dev = NULL, first_liq_tx = ?2 WHERE address = ?1",
                        params![t, hash(first)],
                    )?;
                    for n in first..first + count {
                        c.execute(
                            "INSERT INTO swaps VALUES (?1, 1, ?2, ?3, 'p', ?4, 1, 10, 0.01, NULL, NULL, NULL)",
                            params![hash(n), n, NOW - 60, t],
                        )?;
                    }
                    Ok(())
                })
                .unwrap();
            refresh(&ctx, t, NOW).await.unwrap();
        }
        let (url, calls) = fake_rpc(hash(2005));
        ctx.rpc = Rpc::new(vec![url]);
        let mut last = String::new();
        look_up(&ctx, NOW, &mut last).await.unwrap();
        assert!(calls.load(std::sync::atomic::Ordering::SeqCst) <= LOOKUPS_PER_TICK);
        // The hot token does not take everything; an unavailable sender only holds back its own token.
        let small = stats(&ctx, "small");
        assert!(small.1 >= 8 && !small.3, "{small:?}");
        assert!((130..=140).contains(&stats(&ctx, "hot").1), "{:?}", stats(&ctx, "hot"));
        for _ in 0..2 {
            look_up(&ctx, NOW, &mut last).await.unwrap();
        }
        assert_eq!(stats(&ctx, "hot").1, 200);
        assert!(stats(&ctx, "hot").3);
        assert_eq!((stats(&ctx, "small").1, stats(&ctx, "small").3), (11, false));
        // The sender shows up later.
        ctx.rpc = Rpc::new(vec![fake_rpc(String::new()).0]);
        look_up(&ctx, NOW, &mut last).await.unwrap();
        assert_eq!((stats(&ctx, "small").1, stats(&ctx, "small").3), (12, true));
    }

    #[tokio::test]
    async fn failed_lookup_changes_nothing() {
        let ctx = ctx();
        add_token(&ctx, "t", 3600);
        add_wallets(&ctx, "t", 39, 10);
        add_swap(&ctx, "t", 100, true, None);
        refresh(&ctx, "t", NOW).await.unwrap();
        look_up(&ctx, NOW, &mut String::new()).await.unwrap();
        let (_, buyers, sellers, complete, _) = stats(&ctx, "t");
        assert_eq!((buyers, sellers, complete), (39, 10, false));
        assert!(candidates(&ctx).unwrap().is_empty());
    }
}

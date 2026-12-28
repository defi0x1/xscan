use crate::{
    Ctx, boost,
    constants::{T_BOOSTED, TOPICS, quote},
    db::Db,
    events::{Event, decode},
    market,
    types::{Dex, RawLog, Tick, TokenMeta},
};
use alloy_primitives::{I256, U256};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::{
    collections::{BTreeSet, HashMap},
    time::{Duration, Instant},
};
use tokio::sync::broadcast;

const CHUNK: u64 = 100;
const POLL: Duration = Duration::from_secs(5);
/// The head minus this many blocks is safe to read.
const HEAD_MARGIN: u64 = 2;
const LATE_BLOCKS: u64 = 60;
const KEEP_SWAPS_SECS: i64 = 25 * 3600;

/// Everything read from the network for one block range.
struct Chunk {
    from: u64,
    to: u64,
    /// Timestamp of block `to`.
    now: i64,
    /// In chain order.
    events: Vec<(RawLog, Event)>,
    meta: HashMap<String, TokenMeta>,
}

/// Poll every 5 s forever. Returns only on an unrecoverable error.
pub async fn run(ctx: Ctx, ticks: broadcast::Sender<Tick>) -> Result<()> {
    let mut cursor = ctx.db.with(|c| read_cursor(c))?;
    let mut last_cleanup: Option<Instant> = None;
    // Head as last read, and when: 1 block = 1 s, so lag is known even while the RPC is down.
    let mut head_seen: Option<(u64, Instant)> = None;
    let mut backfilling = true;
    let mut late = false;
    loop {
        let mut more = false;
        match next_chunk(&ctx, cursor, &mut head_seen).await {
            Ok(Some((chunk, caught_up))) => {
                let okb_usd = *ctx.okb_usd.borrow();
                // A database error is not transient: let it end the process.
                let touched = ctx.db.with(|c| store(c, &chunk, okb_usd))?;
                cursor = Some(chunk.to);
                more = !caught_up;
                if caught_up {
                    backfilling = false;
                }
                tracing::debug!(
                    from = chunk.from,
                    to = chunk.to,
                    touched = touched.len(),
                    caught_up,
                    "chunk stored"
                );
                // No receiver is fine.
                let _ = ticks.send(Tick {
                    block: chunk.to,
                    now: chunk.now,
                    caught_up,
                    touched,
                });
                if last_cleanup.is_none_or(|t| t.elapsed() >= Duration::from_secs(3600)) {
                    delete_old_swaps(&ctx.db, chunk.now)?;
                    last_cleanup = Some(Instant::now());
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("collector: will retry: {e:#}"),
        }
        if let (Some((head, at)), Some(cursor), false) = (head_seen, cursor, backfilling) {
            let behind = (head + at.elapsed().as_secs()).saturating_sub(cursor);
            if behind > LATE_BLOCKS && !late {
                tracing::warn!(behind, "collector is late");
            }
            late = behind > LATE_BLOCKS;
        }
        if !more {
            tokio::time::sleep(POLL).await;
        }
    }
}

pub(crate) fn read_cursor(conn: &Connection) -> Result<Option<u64>> {
    let block: Option<i64> = conn
        .query_row("SELECT block FROM cursor WHERE id = 1", [], |r| r.get(0))
        .optional()?;
    Ok(block.map(|b| b as u64))
}

/// The next range after the cursor and whether it reaches the head. None when there is no new block.
async fn next_chunk(
    ctx: &Ctx,
    cursor: Option<u64>,
    head_seen: &mut Option<(u64, Instant)>,
) -> Result<Option<(Chunk, bool)>> {
    let head = ctx.rpc.block_number().await?;
    *head_seen = Some((head, Instant::now()));
    let safe = head.saturating_sub(HEAD_MARGIN);
    let from = match cursor {
        Some(c) => c + 1,
        None => safe.saturating_sub(ctx.cfg.backfill_blocks),
    };
    if from > safe {
        return Ok(None);
    }
    let to = safe.min(from + CHUNK - 1);
    let now = ctx.rpc.block_timestamp(to).await?;
    let boost_contract = ctx.cfg.boost_contract.as_deref();
    let mut logs = ctx.rpc.logs(from, to, &topics(boost_contract)).await?;
    logs.sort_by_key(|l| (l.block, l.log_index));
    let events: Vec<_> = logs
        .into_iter()
        .filter_map(|l| decode(&l).or_else(|| boost::decode(&l, boost_contract?)).map(|e| (l, e)))
        .collect();
    let tokens = ctx.db.with(|c| unknown_tokens(c, &events))?;
    let meta = market::fetch_token_meta(&ctx.rpc, &tokens).await?;
    Ok(Some((
        Chunk {
            from,
            to,
            now,
            events,
            meta,
        },
        to == safe,
    )))
}

fn topics(boost_contract: Option<&str>) -> Vec<&'static str> {
    TOPICS.into_iter().chain(boost_contract.map(|_| T_BOOSTED)).collect()
}

/// (token, quote, quote_is_0) when exactly one side is a quote.
fn sides<'a>(token0: &'a str, token1: &'a str) -> Option<(&'a str, &'a str, bool)> {
    match (quote(token0).is_some(), quote(token1).is_some()) {
        (true, false) => Some((token1, token0, true)),
        (false, true) => Some((token0, token1, false)),
        _ => None,
    }
}

fn unknown_tokens(conn: &Connection, events: &[(RawLog, Event)]) -> Result<Vec<String>> {
    let mut known = conn.prepare("SELECT 1 FROM tokens WHERE address = ?1")?;
    let mut out = BTreeSet::new();
    for (_, event) in events {
        if let Event::PoolCreated { token0, token1, .. } = event
            && let Some((token, _, _)) = sides(token0, token1)
            && !known.exists([token])?
        {
            out.insert(token.to_string());
        }
    }
    Ok(out.into_iter().collect())
}

/// Applies a chunk and moves the cursor in one transaction. Returns the tokens touched.
fn store(conn: &mut Connection, chunk: &Chunk, okb_usd: f64) -> Result<Vec<String>> {
    let tx = conn.transaction()?;
    // Liquidity changes are deltas: a range that is already stored must not be applied again.
    if read_cursor(&tx)?.is_some_and(|c| c >= chunk.from) {
        return Ok(vec![]);
    }
    let mut touched = BTreeSet::new();
    for (log, event) in &chunk.events {
        let at = chunk.now - (chunk.to - log.block) as i64;
        touched.extend(apply(&tx, log, event, at, &chunk.meta, okb_usd)?);
    }
    tx.execute(
        "INSERT OR REPLACE INTO cursor (id, block) VALUES (1, ?1)",
        [chunk.to as i64],
    )?;
    tx.commit()?;
    Ok(touched.into_iter().collect())
}

struct Pool {
    token: String,
    quote: String,
    quote_is_0: bool,
    dex: Dex,
    decimals: u8,
    reserves: Option<(U256, U256)>, // quote, token
}

/// None for an unknown pool, and for those of an imported token that nobody looks at any more. V4 pools are always followed:
/// their liquidity is a sum of events, and an import could not read the missing ones again.
fn load_pool(tx: &Transaction, id: &str) -> Result<Option<Pool>> {
    let row = tx
        .prepare_cached(
            "SELECT p.token, p.quote, p.quote_is_0, p.dex, t.decimals, p.reserve_quote, p.reserve_token
             FROM pools p JOIN tokens t ON t.address = p.token
             WHERE p.id = ?1 AND (t.status <> 'imported' OR t.viewed_at IS NOT NULL OR p.dex = 'uni_v4')",
        )?
        .query_row([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, u8>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })
        .optional()?;
    let Some((token, quote, quote_is_0, dex, decimals, rq, rt)) = row else {
        return Ok(None);
    };
    let reserves = match (rq, rt) {
        (Some(q), Some(t)) => Some((q.parse()?, t.parse()?)),
        _ => None,
    };
    let dex = Dex::parse(&dex).with_context(|| format!("unknown dex {dex}"))?;
    Ok(Some(Pool {
        token,
        quote,
        quote_is_0,
        dex,
        decimals,
        reserves,
    }))
}

/// Returns the token when the event is a swap or a liquidity change of a known pool.
pub(crate) fn apply(
    tx: &Transaction,
    log: &RawLog,
    event: &Event,
    at: i64,
    meta: &HashMap<String, TokenMeta>,
    okb_usd: f64,
) -> Result<Option<String>> {
    match event {
        Event::PoolCreated {
            pool,
            dex,
            token0,
            token1,
            sqrt_price,
        } => {
            let Some((token, quote, quote_is_0)) = sides(token0, token1) else {
                return Ok(None);
            };
            if let Some(m) = meta.get(token) {
                tx.execute(
                    "INSERT OR IGNORE INTO tokens (address, symbol, name, decimals, total_supply) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![token, m.symbol, m.name, m.decimals, m.total_supply.to_string()],
                )?;
            }
            // Selects nothing when the token was refused for lack of metadata.
            tx.execute(
                "INSERT OR IGNORE INTO pools (id, token, quote, quote_is_0, dex, created_block, sqrt_price)
                 SELECT ?1, address, ?3, ?4, ?5, ?6, ?7 FROM tokens WHERE address = ?2",
                params![pool, token, quote, quote_is_0, dex.as_str(), log.block as i64, sqrt_price.map(|p| p.to_string())],
            )?;
            Ok(None)
        }
        Event::V4Modify {
            pool: id,
            tick_lower,
            tick_upper,
            delta,
        } => {
            let Some(pool) = load_pool(tx, id)? else {
                return Ok(None);
            };
            let old: Option<String> = tx
                .prepare_cached("SELECT liquidity FROM v4_positions WHERE pool = ?1 AND tick_lower = ?2 AND tick_upper = ?3")?
                .query_row(params![id, tick_lower, tick_upper], |r| r.get(0))
                .optional()?;
            let old: I256 = old.as_deref().unwrap_or("0").parse()?;
            let new = old.checked_add(*delta).context("v4 liquidity overflow")?;
            if new.is_zero() {
                tx.prepare_cached("DELETE FROM v4_positions WHERE pool = ?1 AND tick_lower = ?2 AND tick_upper = ?3")?
                    .execute(params![id, tick_lower, tick_upper])?;
            } else {
                tx.prepare_cached("INSERT OR REPLACE INTO v4_positions (pool, tick_lower, tick_upper, liquidity) VALUES (?1, ?2, ?3, ?4)")?
                    .execute(params![id, tick_lower, tick_upper, new.to_string()])?;
            }
            if delta.is_positive() {
                set_first_liq(tx, &pool.token, at, &log.tx)?;
            }
            Ok(Some(pool.token))
        }
        Event::Sync {
            pool: id,
            reserve0,
            reserve1,
        } => {
            let Some(pool) = load_pool(tx, id)? else {
                return Ok(None);
            };
            let (quote, token) = if pool.quote_is_0 {
                (reserve0, reserve1)
            } else {
                (reserve1, reserve0)
            };
            tx.prepare_cached(
                "UPDATE pools SET reserve_quote = ?2, reserve_token = ?3 WHERE id = ?1",
            )?
            .execute(params![id, quote.to_string(), token.to_string()])?;
            if !quote.is_zero() && !token.is_zero() {
                set_first_liq(tx, &pool.token, at, &log.tx)?;
            }
            Ok(Some(pool.token))
        }
        Event::Swap {
            pool: id,
            amount0,
            amount1,
            sqrt_price,
        } => {
            let Some(pool) = load_pool(tx, id)? else {
                return Ok(None);
            };
            if let Some(p) = sqrt_price {
                tx.prepare_cached("UPDATE pools SET sqrt_price = ?2 WHERE id = ?1")?
                    .execute(params![id, p.to_string()])?;
            }
            if pool.dex == Dex::UniV3 {
                set_first_liq(tx, &pool.token, at, &log.tx)?;
            }
            store_swap(
                tx,
                log,
                at,
                id,
                &pool,
                if pool.quote_is_0 { *amount0 } else { *amount1 },
                *sqrt_price,
                okb_usd,
            )?;
            Ok(Some(pool.token))
        }
        Event::Boosted { token, payer, amount } => {
            boost::store(tx, log, at, token, payer, *amount, okb_usd)?;
            // Not "touched": a payment is no reason to look at the token.
            Ok(None)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn store_swap(
    tx: &Transaction,
    log: &RawLog,
    at: i64,
    id: &str,
    pool: &Pool,
    quote_amount: I256,
    sqrt_price: Option<U256>,
    okb_usd: f64,
) -> Result<()> {
    let quote_decimals = quote(&pool.quote)
        .context("pool with an unknown quote")?
        .decimals;
    let quote_usd = market::quote_usd(&pool.quote, okb_usd).context("no OKB price")?;
    let price = match (sqrt_price, pool.reserves) {
        (Some(p), _) => {
            market::price_from_sqrt(p, pool.quote_is_0, quote_decimals, pool.decimals, quote_usd)
        }
        (None, Some((q, t))) => {
            market::price_from_reserves(q, t, quote_decimals, pool.decimals, quote_usd)
        }
        (None, None) => None,
    };
    // Dust that moves no quote is neither a buy nor a sell; counting it would make fake sellers free.
    let Some(price) = price.filter(|_| !quote_amount.is_zero()) else {
        return Ok(());
    };
    let usd =
        f64::from(quote_amount.unsigned_abs()) / 10f64.powi(quote_decimals.into()) * quote_usd;
    let pools = pool_liquidities(tx, &pool.token, pool.decimals, okb_usd)?;
    let liquidity = pools.iter().find(|(p, _)| p == id).and_then(|(_, l)| *l);
    // The first of equals, as market::token_market picks it.
    let is_main = if let [_] = pools[..] {
        Some(true)
    } else if pools.iter().any(|(_, l)| l.is_none()) {
        None
    } else {
        let best = pools.iter().fold(None, |best: Option<&(String, Option<f64>)>, p| match best {
            Some(b) if p.1 <= b.1 => Some(b),
            _ => Some(p),
        });
        Some(best.is_some_and(|b| b.0 == id))
    };
    tx.prepare_cached(
        "INSERT OR IGNORE INTO swaps (tx, log_index, block, at, pool, token, is_buy, usd, price_usd, liquidity_usd, is_main)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?
    .execute(params![log.tx, log.log_index as i64, log.block as i64, at, id, pool.token, quote_amount.is_positive(), usd, price, liquidity, is_main])?;
    Ok(())
}

/// Liquidity in USD of every pool of the token, right now. None for V3: only balanceOf knows it.
fn pool_liquidities(tx: &Transaction, token: &str, token_decimals: u8, okb_usd: f64) -> Result<Vec<(String, Option<f64>)>> {
    let mut st = tx.prepare_cached(
        "SELECT id, quote, quote_is_0, dex, sqrt_price, reserve_quote FROM pools WHERE token = ?1 ORDER BY created_block, id",
    )?;
    let rows = st
        .query_map([token], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut positions = tx.prepare_cached("SELECT tick_lower, tick_upper, liquidity FROM v4_positions WHERE pool = ?1")?;
    let mut out = vec![];
    for (id, quote_address, quote_is_0, dex, sqrt_price, reserve_quote) in rows {
        let decimals = quote(&quote_address).context("pool with an unknown quote")?.decimals;
        let usd = market::quote_usd(&quote_address, okb_usd).context("no OKB price")?;
        let unit = 10f64.powi(decimals.into());
        let liquidity = match Dex::parse(&dex).with_context(|| format!("unknown dex {dex}"))? {
            Dex::UniV3 => None,
            // Both sides of a V2 pool are worth the same.
            Dex::UniV2 | Dex::PotatoV2 => {
                let raw: f64 = reserve_quote.as_deref().unwrap_or("0").parse::<U256>()?.into();
                Some(2.0 * raw / unit * usd)
            }
            Dex::UniV4 => {
                let held: Vec<(i32, i32, f64)> = positions
                    .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?.parse().unwrap_or(0.0))))?
                    .collect::<rusqlite::Result<_>>()?;
                let price: U256 = sqrt_price.as_deref().unwrap_or("0").parse()?;
                let token_usd = market::price_from_sqrt(price, quote_is_0, decimals, token_decimals, usd);
                Some(token_usd.map_or(0.0, |token_usd| {
                    let (q, t) = market::v4_amounts(price, quote_is_0, &held);
                    market::pool_usd(q / unit * usd, t / 10f64.powi(token_decimals.into()) * token_usd)
                }))
            }
        };
        out.push((id, liquidity));
    }
    Ok(out)
}

fn set_first_liq(tx: &Transaction, token: &str, at: i64, hash: &str) -> Result<()> {
    tx.prepare_cached("UPDATE tokens SET first_liq_at = ?2, first_liq_tx = ?3 WHERE address = ?1 AND first_liq_at IS NULL")?
        .execute(params![token, at, hash])?;
    Ok(())
}

fn delete_old_swaps(db: &Db, now: i64) -> Result<()> {
    let sql = "DELETE FROM swaps WHERE at < ?1 AND token NOT IN (SELECT token FROM flags WHERE final_at IS NULL)";
    let deleted = db.with(|c| Ok(c.execute(sql, [now - KEEP_SWAPS_SECS])?))?;
    tracing::info!(deleted, "old swaps removed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{constants::*, rpc::parse_log};

    const OKB: f64 = 100.0;
    const V4: &str = "0xcbb2eb0048b2d6247f419a4443c4d610c1e281101f3269962ecd09a47d034a08";
    const V4_TOKEN: &str = "0x1991a2de3bd4b07d4229345c62518054dfcceb3d";
    const V2: &str = "0x10742ae1028e876a1c5cdd45f21d6612fb5e8c24";

    fn meta(token: &str) -> (String, TokenMeta) {
        let m = TokenMeta {
            symbol: "S".into(),
            name: "N".into(),
            decimals: 18,
            total_supply: U256::from(1000),
        };
        (token.to_string(), m)
    }

    /// The real logs, plus creations for the three pools that are older than the captured range.
    fn chunk() -> Chunk {
        let raw: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../tests/fixtures/chain/logs.json")).unwrap();
        let logs: Vec<RawLog> = raw.iter().map(|l| parse_log(l).unwrap()).collect();
        let (from, to) = (logs[0].block, logs.last().unwrap().block);
        let old = [
            (
                V2,
                Dex::UniV2,
                "0xe047241d241b318e95d4db9e74a077bf2b23f204",
                WOKB,
            ),
            (
                "0xaabb41f2eb0b7c1746a5f6eacbe035aa0a6ed93f",
                Dex::UniV2,
                "0x1c039475a981d3867600125bc65630cda86af204",
                WOKB,
            ),
            (
                "0xeeeb3c1f61dc3070c675c2670a3f2188a060012d",
                Dex::UniV3,
                "0x779ded0c9e1022225f8e0630b35a9b54be713736",
                "0xb6ceceab302e2e4948951ee7843fc24e92933061",
            ),
        ];
        let mut events: Vec<_> = old
            .map(|(pool, dex, token0, token1)| {
                let e = Event::PoolCreated {
                    pool: pool.into(),
                    dex,
                    token0: token0.into(),
                    token1: token1.into(),
                    sqrt_price: None,
                };
                (logs[0].clone(), e)
            })
            .into();
        events.extend(logs.into_iter().map(|l| (l.clone(), decode(&l).unwrap())));
        let meta = events
            .iter()
            .filter_map(|(_, e)| match e {
                Event::PoolCreated { token0, token1, .. } => {
                    sides(token0, token1).map(|s| meta(s.0))
                }
                _ => None,
            })
            .collect();
        Chunk {
            from,
            to,
            now: 1_000_000,
            events,
            meta,
        }
    }

    fn dump(db: &Db) -> Vec<String> {
        let read = |sql: &str| {
            db.with(|c| {
                let mut s = c.prepare(sql)?;
                let n = s.column_count();
                let rows = s.query_map([], |r| {
                    (0..n)
                        .map(|i| Ok(format!("{:?}", r.get_ref(i)?)))
                        .collect::<rusqlite::Result<Vec<_>>>()
                })?;
                Ok(rows.map(|r| r.unwrap().join("|")).collect::<Vec<_>>())
            })
            .unwrap()
        };
        ["cursor", "tokens", "pools", "v4_positions", "swaps"]
            .iter()
            .flat_map(|t| read(&format!("SELECT * FROM {t} ORDER BY 1, 2")))
            .collect()
    }

    #[test]
    fn stores_real_logs_once() {
        let db = Db::memory();
        let c = chunk();
        let touched = db.with(|d| store(d, &c, OKB)).unwrap();
        assert_eq!(touched.len(), 6);

        // Created, funded and swapped inside the same chunk.
        let (buys, sells, at, hash): (i64, i64, i64, String) = db
            .with(|d| {
                Ok(d.query_row(
                    "SELECT SUM(is_buy), SUM(1 - is_buy), t.first_liq_at, t.first_liq_tx FROM swaps s JOIN tokens t ON t.address = s.token WHERE pool = ?1",
                    [V4],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )?)
            })
            .unwrap();
        assert_eq!((buys, sells), (1, 1));
        let first = c
            .events
            .iter()
            .find(|(_, e)| matches!(e, Event::V4Modify { pool, delta, .. } if pool == V4 && delta.is_positive()))
            .unwrap();
        assert_eq!(
            (at, &hash),
            (c.now - (c.to - first.0.block) as i64, &first.0.tx)
        );

        let before = dump(&db);
        assert!(db.with(|d| store(d, &c, OKB)).unwrap().is_empty());
        assert_eq!(dump(&db), before);
    }

    /// Payments for tokens of the same chunk leave everything but their own table as it is, and wake nobody.
    #[test]
    fn boosts_change_nothing_else() {
        let (plain, boosted) = (Db::memory(), Db::memory());
        let mut c = chunk();
        let touched = plain.with(|d| store(d, &c, OKB)).unwrap();
        for (i, token) in touched.iter().map(String::as_str).chain(["0xunknown"]).enumerate() {
            let log = RawLog { log_index: 1_000_000 + i as u64, ..c.events[0].0.clone() };
            let e = Event::Boosted { token: token.into(), payer: "0xp".into(), amount: U256::from(10u64.pow(19)) };
            c.events.insert(i * 2, (log, e));
        }
        assert_eq!(boosted.with(|d| store(d, &c, OKB)).unwrap(), touched);
        assert_eq!(dump(&boosted), dump(&plain));
        let sql = "SELECT COUNT(*), MIN(boosts) FROM boosts";
        let stored: (i64, i64) = boosted.with(|d| Ok(d.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?)))?)).unwrap();
        assert_eq!(stored, (7, 1000));
    }

    #[test]
    fn asks_for_boosts_only_with_a_contract() {
        assert_eq!(topics(None), TOPICS);
        assert_eq!(topics(Some("0xc")), [&TOPICS[..], &[T_BOOSTED]].concat());
    }

    /// The price from the pool state must agree with what the swapper paid per token.
    #[test]
    fn price_matches_execution() {
        let db = Db::memory();
        let c = chunk();
        db.with(|d| store(d, &c, OKB)).unwrap();
        let mut checked = 0;
        for (log, event) in &c.events {
            let Event::Swap {
                amount0, amount1, ..
            } = event
            else {
                continue;
            };
            let (usd, price): (f64, f64) = db
                .with(|d| {
                    let sql = "SELECT usd, price_usd FROM swaps WHERE tx = ?1 AND log_index = ?2";
                    Ok(
                        d.query_row(sql, params![log.tx, log.log_index as i64], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })?,
                    )
                })
                .unwrap();
            let sizes = [amount0, amount1].map(|a| f64::from(a.unsigned_abs()) / 1e18);
            let paid = sizes
                .iter()
                .map(|s| usd / s)
                .min_by(|a, b| (a / price).ln().abs().total_cmp(&(b / price).ln().abs()))
                .unwrap();
            assert!(
                (paid / price - 1.0).abs() < 0.1,
                "{}: paid {paid}, price {price}",
                log.tx
            );
            checked += 1;
        }
        assert_eq!(checked, 9);
    }

    fn one(events: Vec<Event>, block: u64) -> Chunk {
        let log = |i: usize| RawLog {
            address: String::new(),
            topics: vec![],
            data: vec![],
            block,
            log_index: i as u64,
            tx: format!("0x{block}"),
        };
        let events = events
            .into_iter()
            .enumerate()
            .map(|(i, e)| (log(i), e))
            .collect();
        Chunk {
            from: block,
            to: block,
            now: block as i64,
            events,
            meta: [meta(V4_TOKEN)].into(),
        }
    }

    fn int(x: i64) -> I256 {
        I256::try_from(x).unwrap()
    }

    #[test]
    fn v4_liquidity_is_net_and_dust_is_not_a_swap() {
        let db = Db::memory();
        let modify = |delta| Event::V4Modify {
            pool: V4.into(),
            tick_lower: -60,
            tick_upper: 60,
            delta: int(delta),
        };
        let sqrt_price = Some(U256::ONE << 96);
        let created = Event::PoolCreated {
            pool: V4.into(),
            dex: Dex::UniV4,
            token0: NATIVE.into(),
            token1: V4_TOKEN.into(),
            sqrt_price,
        };
        let dust = Event::Swap {
            pool: V4.into(),
            amount0: int(0),
            amount1: int(1),
            sqrt_price,
        };
        let liquidity = || {
            let sql = "SELECT group_concat(liquidity) FROM v4_positions";
            db.with(|d| Ok(d.query_row(sql, [], |r| r.get::<_, Option<String>>(0))?))
                .unwrap()
        };
        assert!(
            db.with(|d| store(d, &one(vec![created], 1), OKB))
                .unwrap()
                .is_empty()
        );
        db.with(|d| store(d, &one(vec![modify(10), modify(-4), dust], 2), OKB))
            .unwrap();
        assert_eq!(liquidity().as_deref(), Some("6"));
        db.with(|d| store(d, &one(vec![modify(-6)], 3), OKB))
            .unwrap();
        assert_eq!(liquidity(), None);
        let (swaps, at): (i64, i64) = db
            .with(|d| {
                Ok(d.query_row(
                    "SELECT (SELECT COUNT(*) FROM swaps), first_liq_at FROM tokens",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?)
            })
            .unwrap();
        assert_eq!((swaps, at), (0, 2));
    }

    #[test]
    fn a_failed_chunk_leaves_nothing_behind() {
        let db = Db::memory();
        let c = chunk();
        // No OKB price: the first swap fails after rows were written.
        assert!(db.with(|d| store(d, &c, 0.0)).is_err());
        assert!(dump(&db).is_empty());
        db.with(|d| store(d, &c, OKB)).unwrap();
    }

    #[test]
    fn refuses_pools_without_metadata_or_without_exactly_one_quote() {
        let db = Db::memory();
        let created = |id: &str, a: &str, b: &str| Event::PoolCreated {
            pool: id.into(),
            dex: Dex::UniV2,
            token0: a.into(),
            token1: b.into(),
            sqrt_price: None,
        };
        let c = one(
            vec![
                created("0xp1", NATIVE, WOKB),
                created("0xp2", "0xa", "0xb"),
                created("0xp3", "0xa", WOKB),
            ],
            1,
        );
        db.with(|d| store(d, &c, OKB)).unwrap();
        assert_eq!(dump(&db).len(), 1, "only the cursor");
        assert_eq!(db.with(|d| unknown_tokens(d, &c.events)).unwrap(), ["0xa"]);
    }

    #[test]
    fn clean_up_keeps_swaps_of_running_flags() {
        let db = Db::memory();
        db.with(|d| {
            for (tx, token, at) in [("1", "open", 0), ("2", "final", 0), ("3", "none", 0), ("4", "none", 90_000)] {
                d.execute(
                    "INSERT INTO swaps (tx, log_index, block, at, pool, token, is_buy, usd, price_usd) VALUES (?1, 0, 0, ?3, '', ?2, 1, 1, 1)",
                    params![tx, token, at],
                )?;
            }
            for (token, final_at) in [("open", None), ("final", Some(1))] {
                d.execute(
                    "INSERT INTO flags (token, at, price_usd, mcap_usd, liquidity_usd, buyers, sellers, peak_price, final_at) VALUES (?1, 0, 1, 1, 1, 1, 1, 1, ?2)",
                    params![token, final_at],
                )?;
            }
            Ok(())
        })
        .unwrap();
        delete_old_swaps(&db, 90_001).unwrap();
        let left: String = db
            .with(|d| {
                Ok(d.query_row(
                    "SELECT group_concat(tx) FROM (SELECT tx FROM swaps ORDER BY tx)",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(left, "1,4");
    }
}

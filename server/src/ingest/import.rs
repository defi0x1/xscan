//! The last 24 h of any token somebody asks for by address, also one that is older than what the collector follows.
use crate::{
    Ctx,
    analysis::{
        filter::{factory_pools, has_older_pool, refresh},
        market,
    },
    chain::{
        constants::quote,
        events::{Event, decode},
        rpc::call_at,
    },
    db::Db,
    ingest::collector::{apply, insert_token, read_cursor},
    types::{Dex, RawLog, TokenMeta},
};
use alloy_primitives::{U256, hex};
use anyhow::{Context, Result};
use serde::Serialize;
use sqlx::PgConnection;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

const DAY: i64 = 24 * 3600;
/// One day of history: 1 block = 1 s.
const BLOCKS: u64 = if cfg!(test) { 4_000 } else { 86_400 };
const CHUNK: u64 = 100;
/// Three requests of this size fit into the import share of the RPC limit each second.
const CHUNKS_PER_REQUEST: usize = 5;
/// Blocks between two readings of the OKB price.
const PRICE_STEP: u64 = 3_600;
const MAX_SWAPS: usize = 50_000;
const MAX_PER_HOUR: usize = 60;
const MAX_QUEUED: usize = 10;
/// Seconds after the last view.
const FOLLOW_SECS: i64 = 3_600;

#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Queued,
    Importing,
    Ready,
    NotFound,
    Unsupported,
    Busy,
}

#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
pub struct Status {
    pub state: State,
    pub progress: Option<f64>,
}

impl From<State> for Status {
    fn from(state: State) -> Status {
        Status { state, progress: None }
    }
}

/// The queue, and how far each import is. Shared by the web API and the worker.
#[derive(Default)]
pub struct Imports {
    jobs: Mutex<Jobs>,
    wake: Notify,
}

#[derive(Default)]
struct Jobs {
    queue: VecDeque<String>,
    /// Since when the status holds. A finished import that worked is in the database, not here.
    status: HashMap<String, (Status, Instant)>,
    /// Start times of the last hour.
    accepted: VecDeque<Instant>,
}

impl Imports {
    fn jobs(&self) -> MutexGuard<'_, Jobs> {
        let mut jobs = self.jobs.lock().expect("imports mutex poisoned");
        // How long an answer is repeated before the token may be tried again.
        jobs.status.retain(|_, (status, since)| match status.state {
            State::Busy => since.elapsed() < Duration::from_secs(60),
            State::NotFound | State::Unsupported => since.elapsed() < Duration::from_secs(600),
            _ => true,
        });
        while jobs.accepted.front().is_some_and(|at| at.elapsed() >= Duration::from_secs(3600)) {
            jobs.accepted.pop_front();
        }
        jobs
    }

    pub fn get(&self, token: &str) -> Option<Status> {
        self.jobs().status.get(token).map(|(status, _)| *status)
    }

    /// Queue the token unless it already is, or say why not.
    pub fn start(&self, token: &str) -> Status {
        let mut jobs = self.jobs();
        if let Some((status, _)) = jobs.status.get(token) {
            return *status;
        }
        if jobs.queue.len() >= MAX_QUEUED || jobs.accepted.len() >= MAX_PER_HOUR {
            return State::Busy.into();
        }
        let status = State::Queued.into();
        jobs.queue.push_back(token.to_string());
        jobs.accepted.push_back(Instant::now());
        jobs.status.insert(token.to_string(), (status, Instant::now()));
        self.wake.notify_one();
        status
    }

    fn next(&self) -> Option<String> {
        self.jobs().queue.pop_front()
    }

    fn set(&self, token: &str, status: Status) {
        let mut jobs = self.jobs();
        if status.state == State::Ready {
            jobs.status.remove(token);
        } else {
            jobs.status.insert(token.to_string(), (status, Instant::now()));
        }
    }
}

/// What the database knows about an address.
#[derive(PartialEq, Debug)]
enum Known {
    Nothing,
    /// Followed, or it has a place in the track record: nothing to do.
    Ready,
    /// Imported before, with blocks missing.
    Gap,
    /// No longer followed, or never correctly.
    Old,
    /// Not a day old as far as we know, but without numbers.
    Young,
}

async fn known(c: &mut PgConnection, token: &str, now: i64) -> Result<Known> {
    let row: Option<(String, bool, Option<i64>, bool, bool)> = sqlx::query_as(
        "SELECT status, gap_from IS NULL, first_liq_at, EXISTS (SELECT 1 FROM stats WHERE token = address),
                EXISTS (SELECT 1 FROM flags WHERE token = address)
         FROM tokens WHERE address = $1",
    )
    .bind(token)
    .fetch_optional(c)
    .await?;
    let Some((status, complete, first_liq_at, has_stats, flagged)) = row else {
        return Ok(Known::Nothing);
    };
    Ok(match status.as_str() {
        _ if flagged => Known::Ready,
        "imported" if complete => Known::Ready,
        "imported" => Known::Gap,
        _ if first_liq_at.is_some_and(|at| at < now - DAY) => Known::Old,
        _ if has_stats => Known::Ready,
        _ => Known::Young,
    })
}

pub async fn is_ready(db: &Db, token: &str, now: i64) -> Result<bool> {
    Ok(known(&mut *db.conn().await?, token, now).await? == Known::Ready)
}

/// Remember that somebody looks at the token. True when blocks are missing and must be imported.
pub async fn viewed(db: &Db, token: &str, now: i64) -> Result<bool> {
    let mut c = db.conn().await?;
    sqlx::query("UPDATE tokens SET viewed_at = $2 WHERE address = $1 AND status = 'imported' AND viewed_at <= $2 - 60")
        .bind(token)
        .bind(now)
        .execute(&mut *c)
        .await?;
    Ok(known(&mut c, token, now).await? == Known::Gap)
}

/// The collector drops the swaps of these tokens from the block after the cursor on.
async fn stop_unwatched(db: &Db, now: i64) -> Result<u64> {
    let mut t = db.write().await?;
    let stopped = sqlx::query(
        "UPDATE tokens SET viewed_at = NULL, gap_from = COALESCE(gap_from, (SELECT block + 1 FROM cursor)), gap_to = NULL
         WHERE status = 'imported' AND viewed_at < $1",
    )
    .bind(now - FOLLOW_SECS)
    .execute(&mut *t)
    .await?
    .rows_affected();
    t.commit().await?;
    Ok(stopped)
}

pub async fn run(ctx: Ctx, imports: Arc<Imports>) -> Result<()> {
    let ctx = Ctx { rpc: ctx.rpc.for_imports(), ..ctx };
    loop {
        stop_unwatched(&ctx.db, chrono::Utc::now().timestamp()).await?;
        let Some(token) = imports.next() else {
            let _ = tokio::time::timeout(Duration::from_secs(60), imports.wake.notified()).await;
            continue;
        };
        let started = Instant::now();
        let importing = |progress| imports.set(&token, Status { state: State::Importing, progress });
        importing(None);
        let state = import(&ctx, &token, chrono::Utc::now().timestamp(), |p| importing(Some(p))).await;
        let state = state.unwrap_or_else(|e| {
            // What is stored stays, and the next try reads only the rest.
            tracing::warn!(token, "import failed: {e:#}");
            State::Busy
        });
        tracing::info!(token, ?state, secs = started.elapsed().as_secs(), "import ended");
        imports.set(&token, state.into());
    }
}

async fn import(ctx: &Ctx, token: &str, now: i64, progress: impl Fn(f64)) -> Result<State> {
    if quote(token).is_some() {
        return Ok(State::Unsupported);
    }
    let mut c = ctx.db.conn().await?;
    let (known, block) = (known(&mut c, token, now).await?, read_cursor(&mut c).await?);
    drop(c);
    let block = block.context("no block stored yet")?;
    let (mut meta, mut pools) = (None, vec![]);
    match known {
        Known::Ready => return Ok(State::Ready),
        // The collector has recorded any newer pool.
        Known::Gap => {}
        Known::Nothing => {
            meta = market::fetch_token_meta(&ctx.rpc, &[token.to_string()]).await?.remove(token);
            if meta.is_none() {
                return Ok(State::NotFound);
            }
            pools = factory_pools(ctx, token, block).await?;
            if pools.is_empty() {
                return Ok(State::Unsupported);
            }
        }
        // Its own pools may be all there are.
        Known::Old => pools = factory_pools(ctx, token, block).await?,
        Known::Young => {
            // An import takes a token out of the feed for good, so a new one must never get here.
            if !has_older_pool(ctx, token, block).await? {
                return Ok(State::Unsupported);
            }
            pools = factory_pools(ctx, token, block).await?;
        }
    }
    let pools: Vec<_> = pools.into_iter().map(|(q, dex, id)| (q.address, dex, id)).collect();
    let Some(gap) = begin(&ctx.db, token, meta, &pools, now).await? else { return Ok(State::Ready) };
    let cursor_at = ctx.rpc.block_timestamp(gap.cursor).await?;
    read_state(ctx, token, gap.cursor).await?;
    let mut complete = true;
    if gap.from <= gap.to {
        // Shows the price and opens the chart, which then fills from the right.
        refresh(ctx, token, cursor_at).await?;
        complete = read_history(ctx, token, &gap, cursor_at, progress).await?;
    }
    let block = read_cursor(&mut *ctx.db.conn().await?).await?.unwrap_or(gap.cursor);
    refresh(ctx, token, cursor_at + (block - gap.cursor) as i64).await?;
    // gap_to stays when the history was cut off, so that nothing is said about the time before it.
    sqlx::query(
        "UPDATE tokens SET gap_from = NULL, gap_to = CASE WHEN $2 THEN NULL ELSE gap_to END WHERE address = $1",
    )
    .bind(token)
    .bind(complete)
    .execute(&mut *ctx.db.conn().await?)
    .await?;
    Ok(State::Ready)
}

/// Blocks to read, both ends included; empty when from > to. The collector stores everything after `cursor`.
struct Gap {
    cursor: u64,
    from: u64,
    to: u64,
}

/// Hands the token and its pools to the collector, in one transaction with reading how far the collector is.
/// None when the token has been flagged in the meantime.
async fn begin(
    db: &Db,
    token: &str,
    meta: Option<TokenMeta>,
    pools: &[(&str, Dex, String)],
    now: i64,
) -> Result<Option<Gap>> {
    let mut t = db.write().await?;
    let cursor = read_cursor(&mut t).await?.context("no block stored yet")?;
    let oldest = (cursor + 1).saturating_sub(BLOCKS);
    if let Some(m) = meta {
        insert_token(&mut t, token, &m).await?;
    }
    let (status, followed, gap_from, gap_to): (String, bool, Option<i64>, Option<i64>) =
        sqlx::query_as("SELECT status, viewed_at IS NOT NULL, gap_from, gap_to FROM tokens WHERE address = $1")
            .bind(token)
            .fetch_one(&mut *t)
            .await?;
    if status == "flagged" {
        return Ok(None);
    }
    let mut new = 0;
    for (quote, dex, id) in pools {
        new += sqlx::query(
            "INSERT INTO pools (id, token, quote, quote_is_0, dex, created_block) VALUES ($1, $2, $3, $4, $5, 0)
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(token)
        .bind(quote)
        .bind(*quote < token)
        .bind(dex.as_str())
        .execute(&mut *t)
        .await?
        .rows_affected();
    }
    let (from, to) = if status == "imported" {
        if !followed {
            // Out of date; read_state fills it again.
            sqlx::query(
                "UPDATE pools SET sqrt_price = NULL, reserve_quote = NULL, reserve_token = NULL
                 WHERE token = $1 AND dex <> 'uni_v4'",
            )
            .bind(token)
            .execute(&mut *t)
            .await?;
        }
        (oldest.max(gap_from.map_or(0, |b| b as u64)), gap_to.map_or(cursor, |b| b as u64))
    } else if new > 0 {
        (oldest, cursor)
    } else {
        // The collector knows every pool since its creation and never stopped storing the swaps.
        (cursor + 1, cursor)
    };
    sqlx::query(
        "UPDATE tokens SET status = 'imported', first_liq_at = 0, viewed_at = $2, gap_from = $3, gap_to = $4 WHERE address = $1",
    )
    .bind(token)
    .bind(now)
    .bind(from as i64)
    .bind(to as i64)
    .execute(&mut *t)
    .await?;
    // Older than a day, and after a long gap no longer connected to what follows.
    sqlx::query("DELETE FROM swaps WHERE token = $1 AND block < $2")
        .bind(token)
        .bind(oldest as i64)
        .execute(&mut *t)
        .await?;
    t.commit().await?;
    Ok(Some(Gap { cursor, from, to }))
}

/// The state of the pools at `block`, unless the collector has seen a newer one by now.
async fn read_state(ctx: &Ctx, token: &str, block: u64) -> Result<()> {
    let pools: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT id, quote_is_0, dex = 'uni_v3' FROM pools
         WHERE token = $1 AND dex <> 'uni_v4' AND sqrt_price IS NULL AND reserve_quote IS NULL",
    )
    .bind(token)
    .fetch_all(&mut *ctx.db.conn().await?)
    .await?;
    // slot0() and getReserves()
    let calls = pools.iter().map(|(id, _, v3)| call_at(id, if *v3 { "0x3850c7bd" } else { "0x0902f1ac" }, block));
    let found = ctx.rpc.batch(calls.collect()).await?;
    let mut t = ctx.db.write().await?;
    for ((id, quote_is_0, v3), answer) in pools.iter().zip(&found) {
        let data = answer.as_ref().and_then(|v| hex::decode(v.as_str()?).ok()).unwrap_or_default();
        let word = |i: usize| data.get(i * 32..(i + 1) * 32).map(|w| U256::from_be_slice(w).to_string());
        let (first, second) = word(0).zip(word(1)).with_context(|| format!("no state of pool {id}"))?;
        let (sqrt_price, quote, token) = match (*v3, *quote_is_0) {
            (true, _) => (Some(first), None, None),
            (false, true) => (None, Some(first), Some(second)),
            (false, false) => (None, Some(second), Some(first)),
        };
        sqlx::query(
            "UPDATE pools SET sqrt_price = $2, reserve_quote = $3, reserve_token = $4
             WHERE id = $1 AND sqrt_price IS NULL AND reserve_quote IS NULL",
        )
        .bind(id)
        .bind(sqrt_price)
        .bind(quote)
        .bind(token)
        .execute(&mut *t)
        .await?;
    }
    Ok(t.commit().await?)
}

/// Stores the swaps of the gap, newest chunk first. False when MAX_SWAPS ended it early.
async fn read_history(ctx: &Ctx, token: &str, gap: &Gap, cursor_at: i64, progress: impl Fn(f64)) -> Result<bool> {
    let pools: Vec<String> = sqlx::query_scalar("SELECT id FROM pools WHERE token = $1 AND dex <> 'uni_v4'")
        .bind(token)
        .fetch_all(&mut *ctx.db.conn().await?)
        .await?;
    let blocks = gap.to - gap.from + 1;
    let price_blocks: Vec<u64> =
        (0..=blocks.div_ceil(PRICE_STEP)).map(|i| gap.to.saturating_sub(i * PRICE_STEP)).collect();
    let okb = market::okb_prices_at(&ctx.rpc, &price_blocks).await;
    let ranges: Vec<(u64, u64)> = (0..blocks.div_ceil(CHUNK))
        .map(|i| gap.to - i * CHUNK)
        .map(|to| (gap.from.max((to + 1).saturating_sub(CHUNK)), to))
        .collect();
    let mut stored = 0;
    for ranges in ranges.chunks(CHUNKS_PER_REQUEST) {
        let found = ctx.rpc.logs_of(&pools, ranges).await?;
        for ((from, to), logs) in ranges.iter().zip(found) {
            let mut events: Vec<_> = logs.into_iter().filter_map(|l| decode(&l).map(|e| (l, e))).collect();
            events.sort_by_key(|(l, _)| (l.block, l.log_index));
            stored += events.iter().filter(|(_, e)| matches!(e, Event::Swap { .. })).count();
            if stored > MAX_SWAPS {
                tracing::info!(token, block = to, "import cut off: too many swaps");
                return Ok(false);
            }
            let nearest = ((gap.to - to + PRICE_STEP / 2) / PRICE_STEP) as usize;
            let okb_usd = okb[nearest].unwrap_or(*ctx.okb_usd.borrow());
            let time = |block: u64| cursor_at - (gap.cursor - block) as i64;
            store(&ctx.db, token, &events, *from, time, okb_usd).await?;
            progress((gap.to - from + 1) as f64 / blocks as f64);
        }
    }
    Ok(true)
}

async fn store(
    db: &Db,
    token: &str,
    events: &[(RawLog, Event)],
    from: u64,
    time: impl Fn(u64) -> i64,
    okb_usd: f64,
) -> Result<()> {
    let mut t = db.write().await?;
    // The collector's code prices a swap from the pool's row, so these old events pass through it. The newest state goes
    // back before the commit: nobody sees the row in between.
    type State = (String, Option<String>, Option<String>, Option<String>);
    let state: Vec<State> =
        sqlx::query_as("SELECT id, sqrt_price, reserve_quote, reserve_token FROM pools WHERE token = $1")
            .bind(token)
            .fetch_all(&mut *t)
            .await?;
    for (log, event) in events {
        apply(&mut t, log, event, time(log.block), &HashMap::new(), okb_usd).await?;
    }
    for (id, sqrt_price, reserve_quote, reserve_token) in state {
        sqlx::query("UPDATE pools SET sqrt_price = $2, reserve_quote = $3, reserve_token = $4 WHERE id = $1")
            .bind(id)
            .bind(sqrt_price)
            .bind(reserve_quote)
            .bind(reserve_token)
            .execute(&mut *t)
            .await?;
    }
    sqlx::query("UPDATE tokens SET gap_to = $2 WHERE address = $1")
        .bind(token)
        .bind(from as i64 - 1)
        .execute(&mut *t)
        .await?;
    Ok(t.commit().await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chain::{constants::*, rpc::Rpc},
        config::Config,
        db::testing,
        ingest::collector,
    };
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        sync::{broadcast, watch},
    };

    const TOKEN: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const V2: &str = "0x2222222222222222222222222222222222222222";
    const V3: &str = "0x3333333333333333333333333333333333333333";
    const C: u64 = 10_000;
    /// Time of block 0.
    const T0: i64 = 1_790_000_000;
    const NOW: i64 = T0 + C as i64;

    fn e18(n: u64) -> U256 {
        U256::from(n) * U256::from(10u64.pow(18))
    }
    fn hex_words(words: &[U256]) -> String {
        hex::encode_prefixed(words.iter().flat_map(|w| w.to_be_bytes::<32>()).collect::<Vec<_>>())
    }

    /// A chain where every token is TOKEN-like. The V2 pool trades every 50 blocks and holds 1000 + block WOKB against 1M tokens.
    struct Chain {
        head: AtomicU64,
        /// What the factories know.
        v2: bool,
        v3: bool,
        /// (from, to) of the address-filtered eth_getLogs calls.
        asked: Mutex<Vec<(u64, u64)>>,
        /// The next such calls fail from this block down.
        broken_below: AtomicU64,
    }

    fn reserves(block: u64) -> [U256; 2] {
        [e18(1_000_000), e18(1000 + block / 50 * 50)]
    }

    impl Chain {
        fn logs(&self, from: u64, to: u64) -> Vec<Value> {
            let log = |b: u64, i: u64, topic: &str, words: &[U256]| {
                json!({ "address": V2, "topics": [topic], "data": hex_words(words), "blockNumber": format!("{b:#x}"),
                        "logIndex": format!("{i:#x}"), "transactionHash": format!("0x{b:064x}") })
            };
            (from..=to)
                .filter(|b| b % 50 == 0)
                .flat_map(|b| {
                    let swap = [U256::ZERO, e18(1), e18(100), U256::ZERO];
                    [log(b, 1, T_V2_SYNC, &reserves(b)), log(b, 2, T_V2_SWAP, &swap)]
                })
                .collect()
        }

        fn answer(&self, method: &str, p: &Value) -> Value {
            let number = |v: &Value| u64::from_str_radix(&v.as_str().unwrap()[2..], 16).ok();
            let address =
                |found: bool, a: &str| if found { format!("0x{:0>64}", &a[2..]) } else { hex_words(&[U256::ZERO]) };
            match method {
                "eth_blockNumber" => json!(format!("{:#x}", self.head.load(Ordering::SeqCst))),
                "eth_getBlockByNumber" => json!({ "timestamp": format!("{:#x}", T0 as u64 + number(&p[0]).unwrap()) }),
                "eth_getLogs" => {
                    let range = (number(&p[0]["fromBlock"]).unwrap(), number(&p[0]["toBlock"]).unwrap());
                    if let Some(addresses) = p[0]["address"].as_array() {
                        if range.0 < self.broken_below.load(Ordering::SeqCst) {
                            return Value::Null;
                        }
                        self.asked.lock().unwrap().push(range);
                        if !addresses.contains(&json!(V2)) {
                            return json!([]);
                        }
                    }
                    json!(self.logs(range.0, range.1))
                }
                "eth_call" => {
                    let (to, data) = (p[0]["to"].as_str().unwrap(), p[0]["data"].as_str().unwrap());
                    let block = p[1].as_str().and_then(|b| u64::from_str_radix(b.trim_start_matches("0x"), 16).ok());
                    match &data[..10] {
                        "0x313ce567" => json!(hex_words(&[U256::from(18)])),
                        "0x18160ddd" => json!(hex_words(&[e18(1_000_000)])),
                        "0xe6a43905" => {
                            json!(address(self.v2 && to == UNI_V2_FACTORY && data.contains(&WOKB[2..]), V2))
                        }
                        "0x1698ee82" => {
                            json!(address(self.v3 && data.contains(&WOKB[2..]) && data.ends_with("0bb8"), V3))
                        }
                        "0x0902f1ac" => json!(hex_words(&reserves(block.unwrap()))),
                        // OKB was worth 25 until half an hour before C, then 100: sqrt(1e18 / 25e6) and sqrt(1e18 / 100e6).
                        "0x3850c7bd" if to == OKB_PRICE_POOL => {
                            let root = if block.unwrap() < C - 1800 { 200_000 } else { 100_000 };
                            json!(hex_words(&[U256::from(root) << 96, U256::ZERO]))
                        }
                        "0x3850c7bd" => json!(hex_words(&[U256::ONE << 96, U256::ZERO])),
                        "0x70a08231" => json!(hex_words(&[e18(500)])),
                        _ => Value::Null,
                    }
                }
                _ => panic!("{method}"),
            }
        }
    }

    async fn chain(pool: PgPool, v2: bool, v3: bool) -> (Ctx, Arc<Chain>) {
        let head = AtomicU64::new(C + 2);
        let chain = Arc::new(Chain { head, v2, v3, asked: Mutex::default(), broken_below: AtomicU64::new(0) });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = chain.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![];
                let body: Vec<Value> = loop {
                    let mut part = [0; 4096];
                    let n = s.read(&mut part).await.unwrap();
                    buf.extend_from_slice(&part[..n]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some((_, b)) = text.split_once("\r\n\r\n")
                        && let Ok(v) = serde_json::from_str(b)
                    {
                        break v;
                    }
                };
                let reply = |q: &Value| json!({ "id": q["id"], "result": served.answer(q["method"].as_str().unwrap(), &q["params"]) });
                let text = Value::Array(body.iter().map(reply).collect()).to_string();
                let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", text.len());
                s.write_all((head + &text).as_bytes()).await.unwrap();
            }
        });
        let ctx = Ctx {
            cfg: Arc::new(Config::from_env().unwrap()),
            db: Db::from(pool),
            rpc: Rpc::new(vec![url]),
            okb_usd: watch::channel(100.0).1,
        };
        exec(&ctx, "INSERT INTO cursor VALUES (1, 10000)").await;
        (ctx, chain)
    }

    async fn exec(ctx: &Ctx, sql: &str) {
        testing::exec(&ctx.db, sql).await
    }
    async fn get<T>(ctx: &Ctx, sql: &str) -> T
    where
        T: sqlx::Type<sqlx::Postgres> + for<'r> sqlx::Decode<'r, sqlx::Postgres> + Send + Unpin,
    {
        testing::get(&ctx.db, sql).await
    }
    async fn run_import(ctx: &Ctx, now: i64) -> State {
        import(ctx, TOKEN, now, |_| {}).await.unwrap()
    }
    fn close(a: f64, b: f64) {
        assert!((a / b - 1.0).abs() < 1e-6, "{a} != {b}");
    }

    #[sqlx::test]
    async fn newest_first_and_the_newest_state_stays(pool: PgPool) {
        let (ctx, chain) = chain(pool, true, false).await;
        let seen = Mutex::new(vec![]);
        let state = import(&ctx, TOKEN, NOW, |p| seen.lock().unwrap().push(p)).await.unwrap();
        assert_eq!(state, State::Ready);
        let asked = chain.asked.lock().unwrap().clone();
        assert_eq!((asked.len(), asked[0], asked[39]), (40, (9901, 10_000), (6001, 6100)));
        assert!(asked.windows(2).all(|w| w[1].1 + 1 == w[0].0), "{asked:?}");
        let seen = seen.into_inner().unwrap();
        assert!(seen.is_sorted() && seen[0] > 0.0 && seen[39] == 1.0);

        // 11,000 WOKB against 1M tokens, at 100 USD.
        close(get(&ctx, "SELECT price_usd FROM stats").await, 1.1);
        close(get(&ctx, "SELECT liquidity_usd FROM stats").await, 2_200_000.0);
        assert_eq!(get::<String>(&ctx, "SELECT reserve_quote FROM pools").await, e18(11_000).to_string());
        assert_eq!(get::<i64>(&ctx, "SELECT COUNT(*) FROM swaps WHERE is_buy").await, 80);
        // Each swap has the reserves, the time and the OKB price of its moment.
        close(get(&ctx, "SELECT price_usd FROM swaps WHERE block = 9000").await, 1.0);
        close(get(&ctx, "SELECT price_usd FROM swaps WHERE block = 7000").await, 8000.0 * 25.0 / 1e6);
        close(get(&ctx, "SELECT usd FROM swaps WHERE block = 7000").await, 25.0);
        assert_eq!(get::<i64>(&ctx, "SELECT at FROM swaps WHERE block = 7000").await, T0 + 7000);
        assert_eq!(get::<Option<i64>>(&ctx, "SELECT COALESCE(gap_from, gap_to) FROM tokens").await, None);
    }

    #[sqlx::test]
    async fn a_quiet_v3_token_has_a_price(pool: PgPool) {
        let (ctx, _) = chain(pool, false, true).await;
        assert_eq!(run_import(&ctx, NOW).await, State::Ready);
        close(get(&ctx, "SELECT price_usd FROM stats").await, 100.0);
        // 500 WOKB and 500 tokens.
        close(get(&ctx, "SELECT liquidity_usd FROM stats").await, 100_000.0);
        assert_eq!(get::<i64>(&ctx, "SELECT COUNT(*) FROM swaps").await, 0);
    }

    #[sqlx::test]
    async fn collector_and_import_meet_without_gap_or_overlap(pool: PgPool) {
        let (ctx, chain) = chain(pool, true, false).await;
        chain.head.store(C + 1002, Ordering::SeqCst);
        let (ticks, _) = broadcast::channel(100);
        let done = async {
            assert_eq!(run_import(&ctx, NOW).await, State::Ready);
            while get::<i64>(&ctx, "SELECT block FROM cursor").await < C as i64 + 1000 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            r = collector::run(ctx.clone(), ticks) => panic!("{r:?}"),
            _ = done => {}
        }
        // Wherever the collector was when the import began.
        let first: i64 = get(&ctx, "SELECT MIN(block) FROM swaps").await;
        assert!((6050..=7050).contains(&first), "{first}");
        assert_eq!(get::<i64>(&ctx, "SELECT COUNT(*) FROM swaps").await, (C as i64 + 1000 - first) / 50 + 1);
        assert_eq!(
            get::<i64>(&ctx, "SELECT COUNT(DISTINCT block) FROM swaps").await,
            (C as i64 + 1000 - first) / 50 + 1
        );
        assert_eq!(get::<String>(&ctx, "SELECT reserve_quote FROM pools").await, e18(12_000).to_string());
    }

    #[sqlx::test]
    async fn reopening_reads_only_the_gap(pool: PgPool) {
        let (ctx, chain) = chain(pool, true, false).await;
        run_import(&ctx, NOW).await;
        // Looked at again, but at most one write a minute.
        let look = async |now| viewed(&ctx.db, TOKEN, now).await.unwrap();
        assert!(!look(NOW + 59).await);
        assert_eq!(get::<i64>(&ctx, "SELECT viewed_at FROM tokens").await, NOW);
        assert!(!look(NOW + 60).await);
        assert_eq!(get::<i64>(&ctx, "SELECT viewed_at FROM tokens").await, NOW + 60);
        assert_eq!(stop_unwatched(&ctx.db, NOW + 60 + FOLLOW_SECS).await.unwrap(), 0);
        assert_eq!(stop_unwatched(&ctx.db, NOW + 61 + FOLLOW_SECS).await.unwrap(), 1);
        assert!(refresh(&ctx, TOKEN, NOW + 5).await.unwrap().is_none());

        // The collector goes on without it.
        chain.head.store(C + 302, Ordering::SeqCst);
        let (ticks, _) = broadcast::channel(100);
        let arrived = async {
            while get::<i64>(&ctx, "SELECT block FROM cursor").await < C as i64 + 300 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            r = collector::run(ctx.clone(), ticks) => panic!("{r:?}"),
            _ = arrived => {}
        }
        assert_eq!(get::<i64>(&ctx, "SELECT block FROM cursor").await, C as i64 + 300);
        assert_eq!(get::<i64>(&ctx, "SELECT COUNT(*) FROM swaps").await, 80);

        assert!(look(NOW + 300).await);
        chain.asked.lock().unwrap().clear();
        assert_eq!(run_import(&ctx, NOW + 300).await, State::Ready);
        assert_eq!(*chain.asked.lock().unwrap(), [(C + 201, C + 300), (C + 101, C + 200), (C + 1, C + 100)]);
        assert!(!look(NOW + 300).await);
        // 6 more; the one at block 6300 is still within the day, those before are not.
        assert_eq!(get::<i64>(&ctx, "SELECT COUNT(*) FROM swaps WHERE block > 10000").await, 6);
        assert_eq!(get::<i64>(&ctx, "SELECT MIN(block) FROM swaps").await, 6350);
        close(get(&ctx, "SELECT price_usd FROM stats").await, 1.13);
    }

    #[sqlx::test]
    async fn a_failed_import_goes_on_where_it_stopped(pool: PgPool) {
        let (ctx, chain) = chain(pool, true, false).await;
        chain.broken_below.store(9_000, Ordering::SeqCst);
        assert!(import(&ctx, TOKEN, NOW, |_| {}).await.is_err());
        assert_eq!(get::<i64>(&ctx, "SELECT gap_to FROM tokens").await, 9_000);
        assert!(!is_ready(&ctx.db, TOKEN, NOW).await.unwrap());
        chain.broken_below.store(0, Ordering::SeqCst);
        chain.asked.lock().unwrap().clear();
        assert_eq!(run_import(&ctx, NOW).await, State::Ready);
        assert_eq!(chain.asked.lock().unwrap()[0], (8_901, 9_000));
        assert_eq!(get::<i64>(&ctx, "SELECT COUNT(*) FROM swaps").await, 80);
        close(get(&ctx, "SELECT price_usd FROM stats").await, 1.1);
    }

    #[sqlx::test]
    async fn what_cannot_be_imported(pool: PgPool) {
        let (ctx, _) = chain(pool, false, false).await;
        // V4 only.
        assert_eq!(run_import(&ctx, NOW).await, State::Unsupported);
        assert_eq!(import(&ctx, WOKB, NOW, |_| {}).await.unwrap(), State::Unsupported);
        assert_eq!(get::<i64>(&ctx, "SELECT COUNT(*) FROM tokens").await, 0);
        let nothing = Ctx { rpc: Rpc::new(vec!["http://127.0.0.1:1".into()]), ..ctx.clone() };
        assert!(import(&nothing, TOKEN, NOW, |_| {}).await.is_err());
    }

    #[sqlx::test]
    async fn known_tokens(pool: PgPool) {
        let (ctx, _) = chain(pool, true, false).await;
        let row = async |status: &str, first: &str| {
            exec(
                &ctx,
                &format!(
                    "DELETE FROM tokens; DELETE FROM pools; DELETE FROM stats;
                     INSERT INTO tokens (address, symbol, name, decimals, total_supply, first_liq_at, status)
                     VALUES ('{TOKEN}', 'T', 'T', 18, '1000000000000000000000000', {first}, '{status}')"
                ),
            )
            .await
        };
        let status = async || get::<String>(&ctx, "SELECT status FROM tokens").await;
        let pool = format!(
            "INSERT INTO pools (id, token, quote, quote_is_0, dex, created_block, reserve_quote, reserve_token)
             VALUES ('{V2}', '{TOKEN}', '{WOKB}', false, 'uni_v2', 1, '5000000000000000000', '1000000000000000000')"
        );
        // Known through a wrong small pool.
        row("expired", "0").await;
        assert_eq!(run_import(&ctx, NOW).await, State::Ready);
        assert_eq!((status().await.as_str(), get::<i64>(&ctx, "SELECT COUNT(*) FROM swaps").await), ("imported", 80));
        // Followed from its creation: the collector has all of it.
        row("expired", &(NOW - DAY - 1).to_string()).await;
        exec(&ctx, &format!("{pool}; DELETE FROM swaps")).await;
        assert_eq!(run_import(&ctx, NOW).await, State::Ready);
        assert_eq!((status().await.as_str(), get::<i64>(&ctx, "SELECT COUNT(*) FROM swaps").await), ("imported", 0));
        close(get(&ctx, "SELECT price_usd FROM stats").await, 500.0);
        // New and still without liquidity: must stay a candidate for the feed.
        row("watching", "NULL").await;
        exec(&ctx, &pool).await;
        assert_eq!((run_import(&ctx, NOW).await, status().await.as_str()), (State::Unsupported, "watching"));
        // The same, but it has an old pool.
        row("watching", "NULL").await;
        assert_eq!((run_import(&ctx, NOW).await, status().await.as_str()), (State::Ready, "imported"));
        // In the track record.
        row("flagged", "0").await;
        exec(
            &ctx,
            &format!(
                "INSERT INTO flags (token, at, price_usd, mcap_usd, liquidity_usd, buyers, sellers, peak_price, final_at)
                 VALUES ('{TOKEN}', 1, 1, 1, 1, 1, 1, 1, 1)"
            ),
        )
        .await;
        assert_eq!((run_import(&ctx, NOW).await, status().await.as_str()), (State::Ready, "flagged"));
    }

    #[tokio::test(start_paused = true)]
    async fn limits() {
        let imports = Imports::default();
        let token = |n: usize| format!("0x{n:040x}");
        for n in 0..MAX_QUEUED {
            assert_eq!(imports.start(&token(n)).state, State::Queued);
        }
        assert_eq!(imports.start(&token(3)).state, State::Queued);
        assert_eq!(imports.start(&token(99)).state, State::Busy);
        assert_eq!(imports.get(&token(99)), None);
        let mut n = MAX_QUEUED;
        while n < MAX_PER_HOUR {
            assert_eq!(imports.next(), Some(token(n - MAX_QUEUED)));
            assert_eq!(imports.start(&token(n)).state, State::Queued);
            n += 1;
        }
        imports.next();
        assert_eq!(imports.start(&token(99)).state, State::Busy);
        // An answer is repeated for a while, then the token may be tried again.
        imports.set(&token(0), State::NotFound.into());
        assert_eq!(imports.start(&token(0)).state, State::NotFound);
        tokio::time::advance(Duration::from_secs(3600)).await;
        assert_eq!(imports.start(&token(0)).state, State::Queued);
        assert_eq!(imports.jobs().accepted.len(), 1);
    }
}

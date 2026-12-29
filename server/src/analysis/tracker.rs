//! Follows each flagged token for 24 hours and writes the final result.
use crate::{
    Ctx,
    analysis::market,
    db::Db,
    types::{Market, Tick},
};
use anyhow::Result;
use tokio::sync::broadcast::{self, error::RecvError};

const DAY: i64 = 24 * 3600;
/// Below this the pool counts as pulled: the token is worth 0.
const DEAD_LIQ: f64 = 1_000.0;

pub async fn run(ctx: Ctx, mut ticks: broadcast::Receiver<Tick>) -> Result<()> {
    loop {
        match ticks.recv().await {
            Ok(tick) => on_tick(&ctx, tick.now).await?,
            Err(RecvError::Lagged(n)) => tracing::warn!("tracker skipped {n} ticks"),
            Err(RecvError::Closed) => return Ok(()),
        }
    }
}

pub(crate) async fn on_tick(ctx: &Ctx, now: i64) -> Result<()> {
    for flag in open_flags(&ctx.db).await? {
        if !flag.is_due(&ctx.db, now).await? {
            continue;
        }
        let state = match market::token_market(ctx, &flag.token).await {
            Ok(Some(m)) => m.into(),
            // A V2 pool drained to zero has no price at all. Without an OKB price the same answer means nothing.
            Ok(None) if *ctx.okb_usd.borrow() > 0.0 => {
                State { alive: false, main_pool: last_pool(&ctx.db, &flag.token).await? }
            }
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(token = flag.token, "tracker: market read failed, will retry: {e:#}");
                continue;
            }
        };
        update(&ctx.db, &flag, now, &state).await?;
    }
    Ok(())
}

struct State {
    alive: bool,
    main_pool: Option<String>,
}

async fn last_pool(db: &Db, token: &str) -> Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT pool FROM swaps WHERE token = $1 ORDER BY block DESC, log_index DESC LIMIT 1")
        .bind(token)
        .fetch_optional(&mut *db.conn().await?)
        .await?)
}

impl From<Market> for State {
    fn from(m: Market) -> State {
        State { alive: m.liquidity_usd >= DEAD_LIQ, main_pool: Some(m.main_pool) }
    }
}

#[derive(sqlx::FromRow)]
struct Flag {
    token: String,
    at: i64,
    last_minute: Option<i64>,
}

impl Flag {
    fn end(&self) -> i64 {
        self.at + DAY
    }
    /// Strictly after: a swap in the very second of the mark still belongs to the 24 h.
    fn is_over(&self, now: i64) -> bool {
        now > self.end()
    }
    /// Times [from, to) of the swaps not folded yet, in minutes that are complete and closed by the 24 h mark.
    fn open_range(&self, now: i64) -> (i64, i64) {
        let from = self.last_minute.map_or(0, |m| (m + 1) * 60);
        // `at` itself is excluded: those swaps made the price the token was flagged at.
        (from.max(self.at + 1), now.min(self.end()) / 60 * 60)
    }
    /// Without new swaps there is nothing to fold, so no need to spend an RPC call on the market.
    async fn is_due(&self, db: &Db, now: i64) -> Result<bool> {
        if self.is_over(now) {
            return Ok(true);
        }
        let (from, to) = self.open_range(now);
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pools p JOIN swaps s ON s.pool = p.id
             WHERE p.token = $1 AND s.at >= $2 AND s.at < $3)",
        )
        .bind(&self.token)
        .bind(from)
        .bind(to)
        .fetch_one(&mut *db.conn().await?)
        .await?)
    }
}

async fn open_flags(db: &Db) -> Result<Vec<Flag>> {
    Ok(sqlx::query_as("SELECT token, at, last_minute FROM flags WHERE final_at IS NULL")
        .fetch_all(&mut *db.conn().await?)
        .await?)
}

/// Folds the new minutes into the peak and the last close and, once the 24 h are over, writes the final value.
/// Each swap carries the liquidity and the main pool of its moment, so late or missed ticks do not change what counts. Where it is
/// unknown (V3) the current state decides for the whole range. Swaps are never read twice.
async fn update(db: &Db, flag: &Flag, now: i64, state: &State) -> Result<()> {
    let (from, to) = flag.open_range(now);
    let mut t = db.write().await?;
    let (best, last): (Option<f64>, Option<f64>) = sqlx::query_as(
        "WITH closes AS (
           SELECT DISTINCT ON (at / 60) at, price_usd, COALESCE(liquidity_usd >= $4, $5) AS counts
           FROM swaps WHERE token = $1 AND at >= $2 AND at < $3 AND COALESCE(is_main, pool = $6)
           ORDER BY at / 60, block DESC, log_index DESC)
         SELECT MAX(price_usd), (SELECT price_usd FROM closes WHERE counts ORDER BY at DESC LIMIT 1)
         FROM closes WHERE counts",
    )
    .bind(&flag.token)
    .bind(from)
    .bind(to)
    .bind(DEAD_LIQ)
    .bind(state.alive)
    .bind(&state.main_pool)
    .fetch_one(&mut *t)
    .await?;
    sqlx::query(
        "UPDATE flags SET peak_price = GREATEST(peak_price, $2), last_close = COALESCE($3, last_close), last_minute = $4
         WHERE token = $1 AND final_at IS NULL",
    )
    .bind(&flag.token)
    .bind(best)
    .bind(last)
    .bind(flag.last_minute.max(Some(to / 60 - 1)))
    .execute(&mut *t)
    .await?;
    if flag.is_over(now) {
        // No close since the flag: the price never moved.
        sqlx::query(
            "UPDATE flags SET price_24h = CASE WHEN $2 THEN COALESCE(last_close, price_usd) ELSE 0 END, final_at = $3
             WHERE token = $1 AND final_at IS NULL",
        )
        .bind(&flag.token)
        .bind(state.alive)
        .bind(flag.end())
        .execute(&mut *t)
        .await?;
    }
    Ok(t.commit().await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{chain::rpc::Rpc, config::Config, db::testing::exec};
    use sqlx::PgPool;
    use std::sync::Arc;
    use tokio::sync::watch;

    /// 20 s into a minute.
    const AT: i64 = 60_000 * 60 + 20;
    const END: i64 = AT + DAY;

    /// One token in a V2 pool against USDT (6 decimals), flagged at $1.
    async fn setup(pg: PgPool) -> Db {
        let db = Db::from(pg);
        exec(
            &db,
            &format!(
                "INSERT INTO tokens (address, symbol, name, decimals, total_supply) VALUES ('t', 'T', 'T', 6, '1000000000000');
                 INSERT INTO flags (token, at, price_usd, mcap_usd, liquidity_usd, buyers, sellers, peak_price)
                 VALUES ('t', {AT}, 1, 1, 20000, 40, 10, 1);"
            ),
        )
        .await;
        pool(&db, "p", 10_000).await;
        db
    }

    /// `usd` on each side, so liquidity is twice that.
    async fn pool(db: &Db, id: &str, usd: u64) {
        let raw = usd * 1_000_000;
        exec(
            db,
            &format!(
                "INSERT INTO pools (id, token, quote, quote_is_0, dex, created_block, reserve_quote, reserve_token)
                 VALUES ('{id}', 't', '0x779ded0c9e1022225f8e0630b35a9b54be713736', false, 'uni_v2', 1, '{raw}', '{raw}')
                 ON CONFLICT (id) DO UPDATE SET reserve_quote = EXCLUDED.reserve_quote, reserve_token = EXCLUDED.reserve_token"
            ),
        )
        .await;
    }

    async fn swap(db: &Db, pool: &str, at: i64, price: f64) {
        exec(
            db,
            &format!(
                "INSERT INTO swaps (tx, log_index, block, at, pool, token, is_buy, usd, price_usd, liquidity_usd, is_main)
                 VALUES ('{pool}', (SELECT COUNT(*) FROM swaps), {at}, {at}, '{pool}', 't', true, 10, {price},
                         (SELECT 2 * reserve_quote::float8 / 1e6 FROM pools WHERE id = '{pool}'),
                         '{pool}' = (SELECT id FROM pools ORDER BY reserve_quote::numeric DESC, id LIMIT 1))"
            ),
        )
        .await;
    }

    fn ctx(db: &Db, okb_usd: f64) -> Ctx {
        let mut cfg = Config::from_env().unwrap();
        cfg.okx = None;
        // The sender may go: a receiver keeps the last value.
        let okb_usd = watch::channel(okb_usd).1;
        Ctx { cfg: Arc::new(cfg), db: db.clone(), rpc: Rpc::new(vec!["http://127.0.0.1:1".into()]), okb_usd }
    }

    async fn tick(db: &Db, now: i64) {
        on_tick(&ctx(db, 50.0), now).await.unwrap();
    }

    /// peak, last_minute, price_24h, final_at
    type Row = (f64, Option<i64>, Option<f64>, Option<i64>);
    async fn flag(db: &Db) -> Row {
        sqlx::query_as("SELECT peak_price, last_minute, price_24h, final_at FROM flags")
            .fetch_one(&mut *db.conn().await.unwrap())
            .await
            .unwrap()
    }

    #[sqlx::test]
    async fn normal_life(pg: PgPool) {
        let db = setup(pg).await;
        swap(&db, "p", AT - 5, 9.0).await; // before the flag
        swap(&db, "p", AT + 100, 3.0).await; // second 0 of its minute
        tick(&db, AT + 159).await;
        assert_eq!(flag(&db).await.0, 1.0, "minute not complete");
        tick(&db, AT + 160).await;
        assert_eq!(flag(&db).await, (3.0, Some(60_002), None, None));
        swap(&db, "p", END - 25, 2.0).await;
        swap(&db, "p", END - 10, 7.0).await; // its minute closes after the mark
        swap(&db, "p", END + 5, 8.0).await;
        tick(&db, END).await;
        assert_eq!(flag(&db).await.3, None, "blocks of the same second may still come");
        tick(&db, END + 1).await;
        assert_eq!(flag(&db).await, (3.0, Some(END / 60 - 1), Some(2.0), Some(END)));
        swap(&db, "p", END + 100, 50.0).await;
        tick(&db, END + 1000).await;
        assert_eq!(flag(&db).await, (3.0, Some(END / 60 - 1), Some(2.0), Some(END)));
    }

    #[sqlx::test]
    async fn spike_inside_a_minute_does_not_count(pg: PgPool) {
        let db = setup(pg).await;
        swap(&db, "p", AT + 110, 20.0).await;
        swap(&db, "p", AT + 120, 2.0).await;
        swap(&db, "p", AT + 120, 1.5).await; // same block, later log
        tick(&db, AT + 300).await;
        assert_eq!(flag(&db).await.0, 1.5);
    }

    #[sqlx::test]
    async fn pool_pulled_after_a_peak(pg: PgPool) {
        let db = setup(pg).await;
        swap(&db, "p", AT + 60, 5.0).await;
        tick(&db, AT + 200).await;
        pool(&db, "p", 499).await;
        swap(&db, "p", AT + 300, 900.0).await;
        tick(&db, AT + 400).await;
        assert_eq!(flag(&db).await.0, 5.0);
        // Liquidity back: what traded while dead still does not count.
        pool(&db, "p", 500).await;
        swap(&db, "p", AT + 600, 6.0).await;
        tick(&db, AT + 700).await;
        assert_eq!(flag(&db).await.0, 6.0);
        // Drained to zero: token_market has no price to give.
        pool(&db, "p", 0).await;
        tick(&db, END + 1).await;
        assert_eq!(flag(&db).await, (6.0, Some(END / 60 - 1), Some(0.0), Some(END)));
    }

    #[sqlx::test]
    async fn trades_in_a_dead_pool_stay_out_of_the_final_numbers(pg: PgPool) {
        let db = setup(pg).await;
        swap(&db, "p", AT + 60, 5.0).await;
        tick(&db, AT + 200).await;
        pool(&db, "p", 499).await;
        swap(&db, "p", AT + 300, 900.0).await;
        tick(&db, AT + 400).await;
        pool(&db, "p", 500).await;
        tick(&db, END + 1).await;
        assert_eq!(flag(&db).await, (5.0, Some(END / 60 - 1), Some(5.0), Some(END)));
    }

    #[sqlx::test]
    async fn missed_ticks_change_nothing(pg: PgPool) {
        let db = setup(pg).await;
        swap(&db, "p", AT + 60, 5.0).await;
        pool(&db, "p", 499).await;
        swap(&db, "p", AT + 300, 900.0).await;
        tick(&db, AT + 400).await; // the first tick after the peak already finds the pool dead
        assert_eq!(flag(&db).await.0, 5.0);
        swap(&db, "p", AT + 500, 900.0).await;
        pool(&db, "p", 500).await; // refilled before the next tick
        tick(&db, END + 1).await;
        assert_eq!(flag(&db).await, (5.0, Some(END / 60 - 1), Some(5.0), Some(END)));
    }

    #[sqlx::test]
    async fn main_pool_changes_during_missed_ticks(pg: PgPool) {
        let db = setup(pg).await;
        for skip in [false, true] {
            exec(
                &db,
                "DELETE FROM swaps; DELETE FROM pools;
                 UPDATE flags SET peak_price = 1, last_minute = NULL, last_close = NULL, price_24h = NULL, final_at = NULL",
            )
            .await;
            pool(&db, "p", 10_000).await;
            pool(&db, "q", 1_000).await;
            swap(&db, "p", AT + 60, 5.0).await;
            swap(&db, "q", AT + 120, 50.0).await; // a side pool then
            if !skip {
                tick(&db, AT + 200).await;
            }
            pool(&db, "p", 0).await;
            swap(&db, "q", AT + 300, 2.0).await; // the main pool now
            tick(&db, END + 1).await;
            assert_eq!(flag(&db).await, (5.0, Some(END / 60 - 1), Some(2.0), Some(END)), "skip {skip}");
        }
    }

    #[sqlx::test]
    async fn no_swaps_at_all(pg: PgPool) {
        let db = setup(pg).await;
        tick(&db, AT + 500).await;
        assert_eq!(flag(&db).await, (1.0, None, None, None));
        tick(&db, END + 1).await;
        assert_eq!(flag(&db).await, (1.0, Some(END / 60 - 1), Some(1.0), Some(END)));
    }

    #[sqlx::test]
    async fn downtime_over_the_mark_gives_the_same_numbers(pg: PgPool) {
        let swaps = [(70, 2.0), (4000, 6.0), (4010, 4.0), (50_000, 5.0), (DAY - 100, 3.0), (DAY + 50, 40.0)];
        let db = setup(pg).await;
        for (t, price) in swaps {
            swap(&db, "p", AT + t, price).await;
        }
        for now in (AT..END + 100).step_by(50) {
            tick(&db, now).await;
        }
        let live = flag(&db).await;
        exec(
            &db,
            "UPDATE flags SET peak_price = 1, last_minute = NULL, last_close = NULL, price_24h = NULL, final_at = NULL",
        )
        .await;
        tick(&db, AT + 200).await;
        tick(&db, END + 90_000).await;
        assert_eq!(live, (5.0, Some(END / 60 - 1), Some(3.0), Some(END)));
        assert_eq!(flag(&db).await, live);
    }

    #[sqlx::test]
    async fn same_tick_twice(pg: PgPool) {
        let db = setup(pg).await;
        swap(&db, "p", AT + 100, 3.0).await;
        for now in [AT + 200, END + 1] {
            tick(&db, now).await;
            let once = flag(&db).await;
            tick(&db, now).await;
            assert_eq!(flag(&db).await, once);
        }
    }

    #[sqlx::test]
    async fn only_the_main_pool_counts(pg: PgPool) {
        let db = setup(pg).await;
        pool(&db, "small", 100).await;
        swap(&db, "small", AT + 100, 70.0).await;
        swap(&db, "p", AT + 100, 2.0).await;
        tick(&db, END + 1).await;
        assert_eq!(flag(&db).await, (2.0, Some(END / 60 - 1), Some(2.0), Some(END)));
    }

    #[sqlx::test]
    async fn unknown_market_is_not_zero_liquidity(pg: PgPool) {
        let db = setup(pg).await;
        swap(&db, "p", AT + 100, 3.0).await;
        // A V3 pool needs the RPC, which refuses here.
        exec(
            &db,
            "UPDATE pools SET dex = 'uni_v3', id = '0xe3be6a0137f1b0602fc1a4841686f43b340a5082', sqrt_price = '79228162514264337593543950336'",
        )
        .await;
        // Takes 16 s: the RPC client backs off before it gives up.
        tick(&db, END + 1).await;
        assert_eq!(flag(&db).await, (1.0, None, None, None));
        // An OKB pool without an OKB price.
        exec(&db, "UPDATE pools SET dex = 'uni_v2', id = 'p', quote = '0xe538905cf8410324e03a5a23c1c177a474d59b2b'")
            .await;
        on_tick(&ctx(&db, 0.0), END + 1).await.unwrap();
        assert_eq!(flag(&db).await, (1.0, None, None, None));
        exec(&db, "UPDATE pools SET quote = '0x779ded0c9e1022225f8e0630b35a9b54be713736'").await;
        tick(&db, END + 500).await;
        assert_eq!(flag(&db).await, (3.0, Some(END / 60 - 1), Some(3.0), Some(END)));
    }
}

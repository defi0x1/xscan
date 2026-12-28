use crate::{
    Ctx,
    db::Db,
    market,
    types::{Market, Tick},
};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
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
    for flag in open_flags(&ctx.db)? {
        if !flag.is_due(&ctx.db, now)? {
            continue;
        }
        let state = match market::token_market(ctx, &flag.token).await {
            Ok(Some(m)) => m.into(),
            // A V2 pool drained to zero has no price at all. Without an OKB price the same answer means nothing.
            Ok(None) if *ctx.okb_usd.borrow() > 0.0 => State { alive: false, main_pool: last_pool(&ctx.db, &flag.token)? },
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(token = flag.token, "tracker: market read failed, will retry: {e:#}");
                continue;
            }
        };
        update(&ctx.db, &flag, now, &state)?;
    }
    Ok(())
}

struct State {
    alive: bool,
    main_pool: Option<String>,
}

fn last_pool(db: &Db, token: &str) -> Result<Option<String>> {
    db.with(|c| {
        Ok(c.query_row("SELECT pool FROM swaps WHERE token = ?1 ORDER BY block DESC, log_index DESC LIMIT 1", [token], |r| r.get(0))
            .optional()?)
    })
}

impl From<Market> for State {
    fn from(m: Market) -> State {
        State { alive: m.liquidity_usd >= DEAD_LIQ, main_pool: Some(m.main_pool) }
    }
}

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
    fn is_due(&self, db: &Db, now: i64) -> Result<bool> {
        if self.is_over(now) {
            return Ok(true);
        }
        let (from, to) = self.open_range(now);
        db.with(|c| {
            Ok(c.prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM pools p JOIN swaps s ON s.pool = p.id
                 WHERE p.token = ?1 AND s.at >= ?2 AND s.at < ?3)",
            )?
            .query_row(params![self.token, from, to], |r| r.get(0))?)
        })
    }
}

fn open_flags(db: &Db) -> Result<Vec<Flag>> {
    db.with(|c| {
        let mut st =
            c.prepare_cached("SELECT token, at, last_minute FROM flags WHERE final_at IS NULL")?;
        let rows = st.query_map([], |r| {
            Ok(Flag { token: r.get(0)?, at: r.get(1)?, last_minute: r.get(2)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

/// Folds the new minutes into the peak and the last close and, once the 24 h are over, writes the final value.
/// Each swap carries the liquidity and the main pool of its moment, so late or missed ticks do not change what counts. Where it is
/// unknown (V3) the current state decides for the whole range. Swaps are never read twice.
fn update(db: &Db, flag: &Flag, now: i64, state: &State) -> Result<()> {
    let (from, to) = flag.open_range(now);
    db.with(|c| {
        let (best, last): (Option<f64>, Option<f64>) = c
                .prepare_cached(
                    "WITH closes AS (
                       SELECT at, price_usd, COALESCE(liquidity_usd >= ?4, ?5) AS counts, ROW_NUMBER() OVER (PARTITION BY at / 60 ORDER BY block DESC, log_index DESC) AS n
                       FROM swaps WHERE token = ?1 AND at >= ?2 AND at < ?3 AND COALESCE(is_main, pool = ?6))
                     SELECT MAX(price_usd), (SELECT price_usd FROM closes WHERE n = 1 AND counts ORDER BY at DESC LIMIT 1)
                     FROM closes WHERE n = 1 AND counts",
                )?
                .query_row(params![flag.token, from, to, DEAD_LIQ, state.alive, state.main_pool], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let last_minute = flag.last_minute.max(Some(to / 60 - 1));
        c.execute(
            "UPDATE flags SET peak_price = MAX(peak_price, COALESCE(?2, 0)), last_close = COALESCE(?3, last_close), last_minute = ?4
             WHERE token = ?1 AND final_at IS NULL",
            params![flag.token, best, last, last_minute],
        )?;
        if flag.is_over(now) {
            // No close since the flag: the price never moved.
            c.execute(
                "UPDATE flags SET price_24h = CASE WHEN ?2 THEN COALESCE(last_close, price_usd) ELSE 0 END, final_at = ?3
                 WHERE token = ?1 AND final_at IS NULL",
                params![flag.token, state.alive, flag.end()],
            )?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, rpc::Rpc};
    use std::sync::Arc;
    use tokio::sync::watch;

    /// 20 s into a minute.
    const AT: i64 = 60_000 * 60 + 20;
    const END: i64 = AT + DAY;

    /// One token in a V2 pool against USDT (6 decimals), flagged at $1.
    fn setup() -> Db {
        let db = Db::memory();
        db.with(|c| {
            c.execute_batch(&format!(
                "INSERT INTO tokens (address, symbol, name, decimals, total_supply) VALUES ('t', 'T', 'T', 6, '1000000000000');
                 INSERT INTO flags (token, at, price_usd, mcap_usd, liquidity_usd, buyers, sellers, peak_price)
                 VALUES ('t', {AT}, 1, 1, 20000, 40, 10, 1);"
            ))?;
            Ok(())
        })
        .unwrap();
        pool(&db, "p", 10_000);
        db
    }

    /// `usd` on each side, so liquidity is twice that.
    fn pool(db: &Db, id: &str, usd: u64) {
        let raw = (usd * 1_000_000).to_string();
        db.with(|c| {
            c.execute(
                "INSERT OR REPLACE INTO pools (id, token, quote, quote_is_0, dex, created_block, reserve_quote, reserve_token)
                 VALUES (?1, 't', '0x779ded0c9e1022225f8e0630b35a9b54be713736', 0, 'uni_v2', 1, ?2, ?2)",
                params![id, raw],
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn swap(db: &Db, pool: &str, at: i64, price: f64) {
        db.with(|c| {
            c.execute(
                "INSERT INTO swaps (tx, log_index, block, at, pool, token, is_buy, usd, price_usd, liquidity_usd, is_main)
                 VALUES (?1, (SELECT COUNT(*) FROM swaps), ?2, ?2, ?1, 't', 1, 10, ?3,
                         (SELECT 2 * reserve_quote / 1e6 FROM pools WHERE id = ?1),
                         ?1 = (SELECT id FROM pools ORDER BY CAST(reserve_quote AS INTEGER) DESC, id LIMIT 1))",
                params![pool, at, price],
            )?;
            Ok(())
        })
        .unwrap();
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
    fn flag(db: &Db) -> Row {
        db.with(|c| {
            Ok(c.query_row("SELECT peak_price, last_minute, price_24h, final_at FROM flags", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?)
        })
        .unwrap()
    }

    #[tokio::test]
    async fn normal_life() {
        let db = setup();
        swap(&db, "p", AT - 5, 9.0); // before the flag
        swap(&db, "p", AT + 100, 3.0); // second 0 of its minute
        tick(&db, AT + 159).await;
        assert_eq!(flag(&db).0, 1.0, "minute not complete");
        tick(&db, AT + 160).await;
        assert_eq!(flag(&db), (3.0, Some(60_002), None, None));
        swap(&db, "p", END - 25, 2.0);
        swap(&db, "p", END - 10, 7.0); // its minute closes after the mark
        swap(&db, "p", END + 5, 8.0);
        tick(&db, END).await;
        assert_eq!(flag(&db).3, None, "blocks of the same second may still come");
        tick(&db, END + 1).await;
        assert_eq!(flag(&db), (3.0, Some(END / 60 - 1), Some(2.0), Some(END)));
        swap(&db, "p", END + 100, 50.0);
        tick(&db, END + 1000).await;
        assert_eq!(flag(&db), (3.0, Some(END / 60 - 1), Some(2.0), Some(END)));
    }

    #[tokio::test]
    async fn spike_inside_a_minute_does_not_count() {
        let db = setup();
        swap(&db, "p", AT + 110, 20.0);
        swap(&db, "p", AT + 120, 2.0);
        swap(&db, "p", AT + 120, 1.5); // same block, later log
        tick(&db, AT + 300).await;
        assert_eq!(flag(&db).0, 1.5);
    }

    #[tokio::test]
    async fn pool_pulled_after_a_peak() {
        let db = setup();
        swap(&db, "p", AT + 60, 5.0);
        tick(&db, AT + 200).await;
        pool(&db, "p", 499);
        swap(&db, "p", AT + 300, 900.0);
        tick(&db, AT + 400).await;
        assert_eq!(flag(&db).0, 5.0);
        // Liquidity back: what traded while dead still does not count.
        pool(&db, "p", 500);
        swap(&db, "p", AT + 600, 6.0);
        tick(&db, AT + 700).await;
        assert_eq!(flag(&db).0, 6.0);
        // Drained to zero: token_market has no price to give.
        pool(&db, "p", 0);
        tick(&db, END + 1).await;
        assert_eq!(flag(&db), (6.0, Some(END / 60 - 1), Some(0.0), Some(END)));
    }

    #[tokio::test]
    async fn trades_in_a_dead_pool_stay_out_of_the_final_numbers() {
        let db = setup();
        swap(&db, "p", AT + 60, 5.0);
        tick(&db, AT + 200).await;
        pool(&db, "p", 499);
        swap(&db, "p", AT + 300, 900.0);
        tick(&db, AT + 400).await;
        pool(&db, "p", 500);
        tick(&db, END + 1).await;
        assert_eq!(flag(&db), (5.0, Some(END / 60 - 1), Some(5.0), Some(END)));
    }

    #[tokio::test]
    async fn missed_ticks_change_nothing() {
        let db = setup();
        swap(&db, "p", AT + 60, 5.0);
        pool(&db, "p", 499);
        swap(&db, "p", AT + 300, 900.0);
        tick(&db, AT + 400).await; // the first tick after the peak already finds the pool dead
        assert_eq!(flag(&db).0, 5.0);
        swap(&db, "p", AT + 500, 900.0);
        pool(&db, "p", 500); // refilled before the next tick
        tick(&db, END + 1).await;
        assert_eq!(flag(&db), (5.0, Some(END / 60 - 1), Some(5.0), Some(END)));
    }

    #[tokio::test]
    async fn main_pool_changes_during_missed_ticks() {
        for skip in [false, true] {
            let db = setup();
            pool(&db, "q", 1_000);
            swap(&db, "p", AT + 60, 5.0);
            swap(&db, "q", AT + 120, 50.0); // a side pool then
            if !skip {
                tick(&db, AT + 200).await;
            }
            pool(&db, "p", 0);
            swap(&db, "q", AT + 300, 2.0); // the main pool now
            tick(&db, END + 1).await;
            assert_eq!(flag(&db), (5.0, Some(END / 60 - 1), Some(2.0), Some(END)), "skip {skip}");
        }
    }

    #[tokio::test]
    async fn no_swaps_at_all() {
        let db = setup();
        tick(&db, AT + 500).await;
        assert_eq!(flag(&db), (1.0, None, None, None));
        tick(&db, END + 1).await;
        assert_eq!(flag(&db), (1.0, Some(END / 60 - 1), Some(1.0), Some(END)));
    }

    #[tokio::test]
    async fn downtime_over_the_mark_gives_the_same_numbers() {
        let swaps = [(70, 2.0), (4000, 6.0), (4010, 4.0), (50_000, 5.0), (DAY - 100, 3.0), (DAY + 50, 40.0)];
        let (live, down) = (setup(), setup());
        for (t, price) in swaps {
            swap(&live, "p", AT + t, price);
            swap(&down, "p", AT + t, price);
        }
        for now in (AT..END + 100).step_by(5) {
            tick(&live, now).await;
        }
        tick(&down, AT + 200).await;
        tick(&down, END + 90_000).await;
        assert_eq!(flag(&live), (5.0, Some(END / 60 - 1), Some(3.0), Some(END)));
        assert_eq!(flag(&down), flag(&live));
    }

    #[tokio::test]
    async fn same_tick_twice() {
        let db = setup();
        swap(&db, "p", AT + 100, 3.0);
        for now in [AT + 200, END + 1] {
            tick(&db, now).await;
            let once = flag(&db);
            tick(&db, now).await;
            assert_eq!(flag(&db), once);
        }
    }

    #[tokio::test]
    async fn only_the_main_pool_counts() {
        let db = setup();
        pool(&db, "small", 100);
        swap(&db, "small", AT + 100, 70.0);
        swap(&db, "p", AT + 100, 2.0);
        tick(&db, END + 1).await;
        assert_eq!(flag(&db), (2.0, Some(END / 60 - 1), Some(2.0), Some(END)));
    }

    #[tokio::test]
    async fn unknown_market_is_not_zero_liquidity() {
        let db = setup();
        swap(&db, "p", AT + 100, 3.0);
        // A V3 pool needs the RPC, which refuses here.
        let set = |sql: &str| db.with(|c| Ok(c.execute(sql, [])?)).unwrap();
        set(
            "UPDATE pools SET dex = 'uni_v3', id = '0xe3be6a0137f1b0602fc1a4841686f43b340a5082', sqrt_price = '79228162514264337593543950336'",
        );
        // Takes 16 s: the RPC client backs off before it gives up.
        tick(&db, END + 1).await;
        assert_eq!(flag(&db), (1.0, None, None, None));
        // An OKB pool without an OKB price.
        set("UPDATE pools SET dex = 'uni_v2', id = 'p', quote = '0xe538905cf8410324e03a5a23c1c177a474d59b2b'");
        on_tick(&ctx(&db, 0.0), END + 1).await.unwrap();
        assert_eq!(flag(&db), (1.0, None, None, None));
        set("UPDATE pools SET quote = '0x779ded0c9e1022225f8e0630b35a9b54be713736'");
        tick(&db, END + 500).await;
        assert_eq!(flag(&db), (3.0, Some(END / 60 - 1), Some(3.0), Some(END)));
    }
}

use super::{
    App,
    boosts::add_trending,
    error::{ApiResult, NOT_FOUND},
    lag_secs, now_of, parse_address,
    text::clean_or_address,
    wall_clock,
};
use crate::{
    chain::constants::{NATIVE, WOKB},
    ingest::import,
    types::{Dex, Risk},
};
use axum::{
    Json,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::json;
use sqlx::{Row, postgres::PgRow, types::Json as SqlJson};
use std::sync::Arc;

/// Below this liquidity a price is worth nothing. The tracker uses the same rule.
const DEAD_LIQ: f64 = 1_000.0;

fn dex_label(dex: String) -> String {
    Dex::parse(&dex).map_or(dex, |d| d.label().to_string())
}

fn quote_symbol(address: &str) -> Option<&'static str> {
    Some(match address {
        NATIVE => "OKB",
        WOKB => "WOKB",
        "0x779ded0c9e1022225f8e0630b35a9b54be713736" => "USDT0",
        "0x74b7f16337b8972027f6196a17a631ac6de26d22" => "USDC",
        "0x4ae46a509f6b1d9056937ba4500cb143933d2dc8" => "USDG",
        "0x1e4a5963abfd975d8c9021ce480b42188849d41d" => "USDT",
        _ => return None,
    })
}

#[derive(Serialize)]
pub(super) struct TokenRow {
    pub(super) address: String,
    symbol: String,
    name: String,
    dex: Option<String>,
    /// None for an imported token: its launch is unknown.
    first_liq_at: Option<i64>,
    status: String,
    /// Loaded because someone asked for its address, see import.rs.
    imported: bool,
    price_usd: Option<f64>,
    mcap_usd: Option<f64>,
    liquidity_usd: Option<f64>,
    volume_usd: Option<f64>,
    swaps: Option<i64>,
    buys: Option<i64>,
    quote_symbol: Option<&'static str>,
    buyers: Option<i64>,
    sellers: Option<i64>,
    wallets_complete: Option<bool>,
    change_5m: Option<f64>,
    change_1h: Option<f64>,
    change_6h: Option<f64>,
    change_24h: Option<f64>,
    spark: Vec<f64>,
    stats_at: Option<i64>,
    /// No longer followed: the numbers stand still at stats_at.
    archived: bool,
    logo: Option<String>,
    website: Option<String>,
    twitter: Option<String>,
    telegram: Option<String>,
    risk: Option<Risk>,
    flag: Option<Flag>,
    /// Active boosts; 0 while the token does not qualify, see can_be_shown.
    pub(super) boosts: i64,
    boost_ends_at: Option<i64>,
    // Only in the feed, see boosts::add_trending.
    pub(super) volume_1h: Option<f64>,
    pub(super) wallets_1h: Option<i64>,
    pub(super) trending_rank: Option<usize>,
}

impl TokenRow {
    /// Whether the token may have boosts and a place in the Trending bar.
    pub(super) fn can_be_shown(&self) -> bool {
        let risky =
            self.risk.as_ref().is_some_and(|r| [r.honeypot, r.cannot_buy, r.cannot_sell_all].contains(&Some(true)));
        self.liquidity_usd.is_some_and(|l| l >= DEAD_LIQ) && self.status != "blocked" && !risky && !self.archived
    }
}

#[derive(Serialize)]
struct Flag {
    at: i64,
    price_usd: f64,
    mcap_usd: f64,
    peak_x: f64,
    now_x: Option<f64>,
    x_24h: Option<f64>,
}

/// Everything a TokenRow needs; $1 is now. A change over a period longer than the token's life starts at its first trade.
/// `spark` jumps from the last swap of a minute to the last swap before that minute, so its cost is 30 index lookups however
/// many swaps the pool has. A swap up to gap_to says nothing about the price at a later time, because swaps between them are
/// not loaded yet.
macro_rules! row_sql {
    ($rest:literal) => {
        concat!(
            "
SELECT t.address, t.symbol, t.name, t.first_liq_at, t.status, t.risk,
  pr.logo IS NOT NULL AS has_logo, pr.website, pr.twitter, pr.telegram,
  st.at AS stats_at,
  CASE t.status WHEN 'imported' THEN t.viewed_at IS NULL
    ELSE t.first_liq_at < $1 - 86400 AND (f.token IS NULL OR f.final_at IS NOT NULL) END AS archived,
  t.gap_to IS NULL AS whole_day, launch.price_usd AS first_price,
  st.dex, st.price_usd, st.mcap_usd, st.liquidity_usd, st.volume_usd, st.swaps, st.buys, st.buyers, st.sellers, st.wallets_complete,
  f.at AS flag_at, f.price_usd AS flag_price, f.mcap_usd AS flag_mcap, f.peak_price, f.price_24h,
  ago_5m.price AS price_5m, ago_1h.price AS price_1h, ago_6h.price AS price_6h, ago_24h.price AS price_24h_ago,
  (SELECT quote FROM pools WHERE id = st.main_pool) AS quote,
  (WITH RECURSIVE closes AS (
     (SELECT at, price_usd, 1 AS n FROM swaps WHERE pool = st.main_pool ORDER BY at DESC, block DESC, log_index DESC LIMIT 1)
     UNION ALL
     SELECT earlier.at, earlier.price_usd, closes.n + 1
     FROM closes CROSS JOIN LATERAL (
       SELECT at, price_usd FROM swaps WHERE pool = st.main_pool AND at < closes.at / 60 * 60
       ORDER BY at DESC, block DESC, log_index DESC LIMIT 1) earlier
     WHERE closes.n < 30)
   SELECT array_agg(price_usd ORDER BY at) FROM closes) AS spark,
  (SELECT COALESCE(SUM(boosts::float8), 0) FROM boosts WHERE token = t.address AND ends_at > $1) AS boosts,
  (SELECT MAX(ends_at) FROM boosts WHERE token = t.address AND ends_at > $1) AS boost_ends_at
FROM tokens t LEFT JOIN stats st ON st.token = t.address LEFT JOIN flags f ON f.token = t.address
  LEFT JOIN profiles pr ON pr.token = t.address
  LEFT JOIN LATERAL (SELECT price_usd FROM swaps WHERE pool = st.main_pool ORDER BY at, block, log_index LIMIT 1) launch ON true ",
            price_ago!("ago_5m", "300"),
            price_ago!("ago_1h", "3600"),
            price_ago!("ago_6h", "21600"),
            price_ago!("ago_24h", "86400"),
            $rest
        )
    };
}

/// The price of the main pool so many seconds ago.
macro_rules! price_ago {
    ($name:literal, $secs:literal) => {
        concat!(
            "LEFT JOIN LATERAL (SELECT CASE WHEN block > COALESCE(t.gap_to, 0) THEN price_usd END AS price FROM swaps
               WHERE pool = st.main_pool AND at <= $1 - ",
            $secs,
            " ORDER BY at DESC, block DESC, log_index DESC LIMIT 1) ",
            $name,
            " ON true "
        )
    };
}

pub(super) fn logo_path(has_logo: bool, address: &str) -> Option<String> {
    has_logo.then(|| format!("/api/logo/{address}"))
}

/// None once the result is final: from then on nothing keeps the price up to date.
pub(super) fn now_x(
    price: Option<f64>,
    liquidity: Option<f64>,
    flag_price: f64,
    price_24h: Option<f64>,
) -> Option<f64> {
    if price_24h.is_some() {
        return None;
    }
    if liquidity? < DEAD_LIQ { Some(0.0) } else { Some(price? / flag_price) }
}

fn read_row(r: &PgRow, with_boosts: bool) -> sqlx::Result<TokenRow> {
    let address: String = r.try_get("address")?;
    let (price_usd, liquidity_usd) = (r.try_get("price_usd")?, r.try_get("liquidity_usd")?);
    let spark: Vec<f64> = r.try_get::<Option<_>, _>("spark")?.unwrap_or_default();
    let imported = r.try_get::<String, _>("status")? == "imported";
    let first: Option<f64> = r.try_get("first_price")?;
    let whole_day: bool = r.try_get("whole_day")?;
    // The first trade of an imported token is only the first one loaded, not its launch.
    let launch = first.filter(|_| !imported);
    let day_start = first.filter(|_| !imported || whole_day);
    // The last close is the price after the newest swap, so it is the current price of the main pool.
    // Swaps may go on after the numbers have stopped, and a change next to an old price would be wrong.
    let archived = r.try_get::<Option<bool>, _>("archived")?.unwrap_or(false);
    let change = |old: Option<f64>| Some((spark.last()? / old.filter(|p| *p > 0.0 && !archived)? - 1.0) * 100.0);
    let flag = match r.try_get::<Option<i64>, _>("flag_at")? {
        None => None,
        Some(at) => {
            let price: f64 = r.try_get("flag_price")?;
            Some(Flag {
                at,
                price_usd: price,
                mcap_usd: r.try_get("flag_mcap")?,
                peak_x: r.try_get::<f64, _>("peak_price")? / price,
                now_x: now_x(price_usd, liquidity_usd, price, r.try_get("price_24h")?),
                x_24h: r.try_get::<Option<f64>, _>("price_24h")?.map(|p| p / price),
            })
        }
    };
    let mut row = TokenRow {
        stats_at: r.try_get("stats_at")?,
        archived,
        logo: logo_path(r.try_get("has_logo")?, &address),
        website: r.try_get("website")?,
        twitter: r.try_get("twitter")?,
        telegram: r.try_get("telegram")?,
        symbol: clean_or_address(r.try_get("symbol")?, &address),
        name: clean_or_address(r.try_get("name")?, &address),
        address,
        dex: r.try_get::<Option<String>, _>("dex")?.map(dex_label),
        first_liq_at: r.try_get::<Option<i64>, _>("first_liq_at")?.filter(|_| !imported),
        status: r.try_get("status")?,
        imported,
        price_usd,
        mcap_usd: r.try_get("mcap_usd")?,
        liquidity_usd,
        volume_usd: r.try_get("volume_usd")?,
        swaps: r.try_get("swaps")?,
        buys: r.try_get("buys")?,
        quote_symbol: r.try_get::<Option<String>, _>("quote")?.and_then(|q| quote_symbol(&q)),
        // The wallets of imported tokens are never looked up.
        buyers: r.try_get::<Option<i64>, _>("buyers")?.filter(|_| !imported),
        sellers: r.try_get::<Option<i64>, _>("sellers")?.filter(|_| !imported),
        wallets_complete: r.try_get::<Option<bool>, _>("wallets_complete")?.filter(|_| !imported),
        change_5m: change(r.try_get::<Option<f64>, _>("price_5m")?.or(launch)),
        change_1h: change(r.try_get::<Option<f64>, _>("price_1h")?.or(launch)),
        change_6h: change(r.try_get::<Option<f64>, _>("price_6h")?.or(launch)),
        change_24h: change(r.try_get::<Option<f64>, _>("price_24h_ago")?.or(day_start)),
        risk: r.try_get::<Option<SqlJson<Risk>>, _>("risk")?.map(|r| r.0),
        // Five digits draw the same line; all seventeen would be a third of the feed.
        spark: spark.iter().map(|p| format!("{p:.4e}").parse().unwrap_or(*p)).collect(),
        flag,
        boosts: 0,
        boost_ends_at: None,
        volume_1h: None,
        wallets_1h: None,
        trending_rank: None,
    };
    if with_boosts && row.can_be_shown() {
        row.boosts = r.try_get::<f64, _>("boosts")? as i64;
        row.boost_ends_at = r.try_get("boost_ends_at")?;
    }
    Ok(row)
}

pub(super) async fn tokens(State(app): State<Arc<App>>) -> ApiResult<Response> {
    app.cached(&app.tokens, async |latest| {
        let now = now_of(latest);
        let with_boosts = app.ctx.cfg.boost_contract.is_some();
        let mut tx = app.ctx.db.snapshot().await?;
        let rows = sqlx::query(row_sql!(
            "WHERE st.token IS NOT NULL AND t.first_liq_at >= $1 - 86400 ORDER BY t.first_liq_at DESC, t.address"
        ))
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;
        let mut rows = rows.iter().map(|r| read_row(r, with_boosts)).collect::<sqlx::Result<Vec<_>>>()?;
        add_trending(&mut tx, now, &mut rows).await?;
        let cfg = &app.ctx.cfg;
        let okb_usd = Some(*app.ctx.okb_usd.borrow()).filter(|p| *p > 0.0);
        Ok(serde_json::to_vec(&json!({
            "now": now,
            "block": latest.map(|(block, _)| block),
            "lag_secs": latest.map(|_| lag_secs(now)),
            "okb_usd": okb_usd,
            "limits": { "min_liq": cfg.min_liq, "min_buyers": cfg.min_buyers, "min_sellers": cfg.min_sellers, "max_age_h": cfg.max_age_h },
            "tokens": rows,
        }))?)
    })
    .await
}

pub(super) async fn logo(State(app): State<Arc<App>>, Path(address): Path<String>) -> ApiResult<Response> {
    let address = parse_address(&address)?;
    let png: Option<Option<Vec<u8>>> = sqlx::query_scalar("SELECT logo FROM profiles WHERE token = $1")
        .bind(address)
        .fetch_optional(&mut *app.ctx.db.conn().await?)
        .await?;
    let png = png.flatten().ok_or(NOT_FOUND)?;
    Ok(([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "public, max-age=86400")], png).into_response())
}

#[derive(Serialize)]
struct Pool {
    id: String,
    dex: String,
    quote_symbol: Option<&'static str>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Trade {
    at: i64,
    is_buy: bool,
    usd: f64,
    price_usd: f64,
    wallet: Option<String>,
    tx: String,
}

#[derive(Serialize)]
pub(super) struct Detail {
    #[serde(flatten)]
    row: TokenRow,
    pools: Vec<Pool>,
    trades: Vec<Trade>,
}

pub(super) async fn token(State(app): State<Arc<App>>, Path(address): Path<String>) -> ApiResult<Json<Detail>> {
    let address = parse_address(&address)?;
    let now = now_of(*app.latest.borrow());
    if import::viewed(&app.ctx.db, &address, wall_clock()).await? {
        app.imports.start(&address);
    }
    let mut tx = app.ctx.db.snapshot().await?;
    let row = sqlx::query(row_sql!("WHERE t.address = $2")).bind(now).bind(&address).fetch_optional(&mut *tx).await?;
    let row = read_row(&row.ok_or(NOT_FOUND)?, app.ctx.cfg.boost_contract.is_some())?;
    let pools: Vec<(String, String, String)> =
        sqlx::query_as("SELECT id, dex, quote FROM pools WHERE token = $1 ORDER BY created_block, id")
            .bind(&address)
            .fetch_all(&mut *tx)
            .await?;
    let pools = pools
        .into_iter()
        .map(|(id, dex, quote)| Pool { id, dex: dex_label(dex), quote_symbol: quote_symbol(&quote) })
        .collect();
    let trades = sqlx::query_as(
        "SELECT at, is_buy, usd, price_usd, wallet, tx FROM swaps WHERE token = $1
         ORDER BY block DESC, log_index DESC LIMIT 50",
    )
    .bind(&address)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(Detail { row, pools, trades }))
}

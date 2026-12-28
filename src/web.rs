use crate::{
    Ctx, boost,
    constants::NATIVE,
    import::{self, Imports, Status},
    types::{Dex, Risk, Tick},
};
use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderName, HeaderValue, StatusCode, Uri, header},
    middleware,
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::get,
};
use rusqlite::{Connection, OptionalExtension, Row as SqlRow};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    borrow::Cow,
    collections::HashMap,
    convert::Infallible,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, broadcast, watch};
use tokio_stream::{Stream, StreamExt, wrappers::WatchStream};

const DAY: i64 = 86_400;
/// Below this liquidity a price is worth nothing. The tracker uses the same rule.
const DEAD_LIQ: f64 = 1_000.0;
const MAX_TEXT_CHARS: usize = 32;
/// A body is rebuilt after this long even without a new tick, so that lag_secs grows while the collector is stuck.
const CACHE_MAX_AGE: Duration = Duration::from_secs(10);
const HEADERS: [(HeaderName, HeaderValue); 3] = [
    (
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    ),
    (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
    (header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")),
];

/// Block and time of the latest tick. None before the first one.
type Latest = Option<(u64, i64)>;

struct App {
    ctx: Ctx,
    latest: watch::Receiver<Latest>,
    tokens: Cache,
    record: Cache,
    boosts: Cache,
    /// Where the boost contract sends the money. None without the boost feature.
    treasury: Option<String>,
    imports: Arc<Imports>,
}

/// Response body and the state it was built from.
type Cache = Mutex<Option<(Latest, Instant, Bytes)>>;

/// Serve the API, the SSE stream and the embedded web/dist files on cfg.listen.
pub async fn run(ctx: Ctx, ticks: broadcast::Sender<Tick>, imports: Arc<Imports>) -> Result<()> {
    let mut ticks = ticks.subscribe();
    let (tx, latest) = watch::channel(None);
    let listen = ctx.cfg.listen.clone();
    // Fatal when it fails: nobody may be sent to a contract that does not answer like ours.
    let treasury = match &ctx.cfg.boost_contract {
        Some(contract) => Some(boost::read_treasury(&ctx.rpc, contract).await?),
        None => None,
    };
    let listener =
        tokio::net::TcpListener::bind(&listen).await.with_context(|| format!("cannot listen on {listen}"))?;
    let forward = async {
        loop {
            match ticks.recv().await {
                Ok(t) => {
                    tx.send_replace(Some((t.block, t.now)));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => bail!("tick channel closed"),
            }
        }
    };
    tokio::select! {
        r = axum::serve(listener, router(ctx, latest, imports, treasury)) => Ok(r?),
        r = forward => r,
    }
}

fn router(ctx: Ctx, latest: watch::Receiver<Latest>, imports: Arc<Imports>, treasury: Option<String>) -> Router {
    Router::new()
        .route("/api/tokens", get(tokens))
        .route("/api/tokens/{address}", get(token))
        .route("/api/tokens/{address}/candles", get(candles))
        .route("/api/import/{address}", get(read_import).post(start_import))
        .route("/api/logo/{address}", get(logo))
        .route("/api/record", get(record))
        .route("/api/boosts", get(boosts))
        .route("/api/boosts/{tx}", get(boost_payment))
        .route("/api/events", get(events))
        .fallback(static_file)
        .layer(middleware::map_response(|mut res: Response| async {
            res.headers_mut().extend(HEADERS);
            res.headers_mut().entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-cache"));
            res
        }))
        // Leaves /api/events and images alone.
        .layer(tower_http::compression::CompressionLayer::new())
        .with_state(Arc::new(App {
            ctx,
            latest,
            tokens: Cache::default(),
            record: Cache::default(),
            boosts: Cache::default(),
            treasury,
            imports,
        }))
}

enum ApiError {
    Client(StatusCode, &'static str),
    Internal(anyhow::Error),
}

const NOT_FOUND: ApiError = ApiError::Client(StatusCode::NOT_FOUND, "not found");

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError::Internal(e.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            ApiError::Client(status, message) => (status, message),
            ApiError::Internal(e) => {
                tracing::error!("request failed: {e:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal error")
            }
        };
        (status, Json(json!({ "error": message }))).into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiError>;

impl App {
    async fn db<T: Send + 'static>(&self, f: impl FnOnce(&Connection) -> Result<T> + Send + 'static) -> Result<T> {
        let db = self.ctx.db.clone();
        tokio::task::spawn_blocking(move || db.with(|c| f(c))).await?
    }

    /// The cached body, or a new one from `build`. The lock is held while building: other requests wait for that result.
    async fn cached(&self, cache: &Cache, build: impl AsyncFnOnce(Latest) -> Result<Vec<u8>>) -> ApiResult<Response> {
        let mut cache = cache.lock().await;
        let latest = *self.latest.borrow();
        let body = match &*cache {
            Some((l, built, body)) if *l == latest && built.elapsed() < CACHE_MAX_AGE => body.clone(),
            _ => {
                let body = Bytes::from(build(latest).await?);
                *cache = Some((latest, Instant::now(), body.clone()));
                body
            }
        };
        Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
    }
}

fn wall_clock() -> i64 {
    chrono::Utc::now().timestamp()
}

fn now_of(latest: Latest) -> i64 {
    latest.map_or_else(wall_clock, |(_, now)| now)
}

fn lag_secs(now: i64) -> i64 {
    (wall_clock() - now).max(0)
}

/// Token text is hostile: drops everything invisible or able to reorder the text around it.
fn clean(text: &str) -> String {
    let invisible = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
                | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e0fff}')
    };
    let text: String = text.chars().filter(|c| !invisible(*c)).collect();
    text.trim().chars().take(MAX_TEXT_CHARS).collect::<String>().trim_end().to_string()
}

/// Cleaned text, or the start of the address when nothing readable is left.
fn clean_or_address(text: &str, address: &str) -> String {
    let text = clean(text);
    if text.is_empty() { address.chars().take(10).collect() } else { text }
}

fn dex_label(dex: String) -> String {
    Dex::parse(&dex).map_or(dex, |d| d.label().to_string())
}

fn quote_symbol(address: &str) -> Option<&'static str> {
    Some(match address {
        NATIVE => "OKB",
        crate::constants::WOKB => "WOKB",
        "0x779ded0c9e1022225f8e0630b35a9b54be713736" => "USDT0",
        "0x74b7f16337b8972027f6196a17a631ac6de26d22" => "USDC",
        "0x4ae46a509f6b1d9056937ba4500cb143933d2dc8" => "USDG",
        "0x1e4a5963abfd975d8c9021ce480b42188849d41d" => "USDT",
        _ => return None,
    })
}

#[derive(Serialize)]
struct Row {
    address: String,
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
    boosts: i64,
    boost_ends_at: Option<i64>,
    // Only in the feed, see add_trending.
    volume_1h: Option<f64>,
    wallets_1h: Option<i64>,
    trending_rank: Option<usize>,
}

impl Row {
    /// Whether the token may have boosts and a place in the Trending bar.
    fn can_be_shown(&self) -> bool {
        let risky = self.risk.as_ref().is_some_and(|r| [r.honeypot, r.cannot_buy, r.cannot_sell_all].contains(&Some(true)));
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

/// Everything a Row needs; ?1 is now. A change over a period longer than the token's life starts at its first trade. `spark` jumps from the last swap of a minute to the last swap before
/// that minute, so its cost is 30 index lookups however many swaps the pool has. A swap up to gap_to says nothing about the
/// price at a later time, because swaps between them are not loaded yet.
const ROW_SQL: &str = "
SELECT t.address, t.symbol, t.name, t.first_liq_at, t.status, t.risk,
  pr.logo IS NOT NULL AS has_logo, pr.website, pr.twitter, pr.telegram,
  st.at AS stats_at,
  CASE t.status WHEN 'imported' THEN t.viewed_at IS NULL
    ELSE t.first_liq_at < ?1 - 86400 AND (f.token IS NULL OR f.final_at IS NOT NULL) END AS archived,
  t.gap_to IS NULL AS whole_day, first.price_usd AS first_price,
  st.dex, st.price_usd, st.mcap_usd, st.liquidity_usd, st.volume_usd, st.swaps, st.buys, st.buyers, st.sellers, st.wallets_complete,
  f.at AS flag_at, f.price_usd AS flag_price, f.mcap_usd AS flag_mcap, f.peak_price, f.price_24h,
  (SELECT CASE WHEN block > COALESCE(t.gap_to, 0) THEN price_usd END FROM swaps WHERE pool = st.main_pool AND at <= ?1 - 300
   ORDER BY at DESC, block DESC, log_index DESC LIMIT 1) AS price_5m,
  (SELECT CASE WHEN block > COALESCE(t.gap_to, 0) THEN price_usd END FROM swaps WHERE pool = st.main_pool AND at <= ?1 - 3600
   ORDER BY at DESC, block DESC, log_index DESC LIMIT 1) AS price_1h,
  (SELECT CASE WHEN block > COALESCE(t.gap_to, 0) THEN price_usd END FROM swaps WHERE pool = st.main_pool AND at <= ?1 - 21600
   ORDER BY at DESC, block DESC, log_index DESC LIMIT 1) AS price_6h,
  (SELECT CASE WHEN block > COALESCE(t.gap_to, 0) THEN price_usd END FROM swaps WHERE pool = st.main_pool AND at <= ?1 - 86400
   ORDER BY at DESC, block DESC, log_index DESC LIMIT 1) AS price_24h_ago,
  (SELECT quote FROM pools WHERE id = st.main_pool) AS quote,
  (WITH RECURSIVE closes(id) AS (
     SELECT (SELECT rowid FROM swaps WHERE pool = st.main_pool ORDER BY at DESC, block DESC, log_index DESC LIMIT 1)
     UNION ALL
     SELECT (SELECT p.rowid FROM swaps p WHERE p.pool = s.pool AND p.at < s.at / 60 * 60
             ORDER BY p.at DESC, p.block DESC, p.log_index DESC LIMIT 1)
     FROM closes JOIN swaps s ON s.rowid = closes.id
     LIMIT 30)
   SELECT json_group_array(price_usd) FROM
     (SELECT s.price_usd FROM closes JOIN swaps s ON s.rowid = closes.id ORDER BY s.at)) AS spark,
  (SELECT TOTAL(boosts) FROM boosts WHERE token = t.address AND ends_at > ?1) AS boosts,
  (SELECT MAX(ends_at) FROM boosts WHERE token = t.address AND ends_at > ?1) AS boost_ends_at
FROM tokens t LEFT JOIN stats st ON st.token = t.address LEFT JOIN flags f ON f.token = t.address
  LEFT JOIN profiles pr ON pr.token = t.address
  LEFT JOIN swaps first ON first.rowid =
    (SELECT rowid FROM swaps WHERE pool = st.main_pool ORDER BY at, block, log_index LIMIT 1) ";

fn logo_path(has_logo: bool, address: &str) -> Option<String> {
    has_logo.then(|| format!("/api/logo/{address}"))
}

/// None once the result is final: from then on nothing keeps the price up to date.
fn now_x(price: Option<f64>, liquidity: Option<f64>, flag_price: f64, price_24h: Option<f64>) -> Option<f64> {
    if price_24h.is_some() {
        return None;
    }
    if liquidity? < DEAD_LIQ { Some(0.0) } else { Some(price? / flag_price) }
}

fn read_row(r: &SqlRow, with_boosts: bool) -> rusqlite::Result<Row> {
    let address: String = r.get("address")?;
    let (price_usd, liquidity_usd) = (r.get("price_usd")?, r.get("liquidity_usd")?);
    let spark: Vec<f64> = serde_json::from_str(&r.get::<_, String>("spark")?).unwrap_or_default();
    let imported = r.get::<_, String>("status")? == "imported";
    let first: Option<f64> = r.get("first_price")?;
    // The first trade of an imported token is only the first one loaded, not its launch.
    let launch = first.filter(|_| !imported);
    let day_start = first.filter(|_| !imported || r.get("whole_day").unwrap_or(false));
    // The last close is the price after the newest swap, so it is the current price of the main pool.
    // Swaps may go on after the numbers have stopped, and a change next to an old price would be wrong.
    let archived = r.get::<_, Option<bool>>("archived")?.unwrap_or(false);
    let change = |old: Option<f64>| Some((spark.last()? / old.filter(|p| *p > 0.0 && !archived)? - 1.0) * 100.0);
    let flag = match r.get("flag_at")? {
        None => None,
        Some(at) => {
            let price: f64 = r.get("flag_price")?;
            Some(Flag {
                at,
                price_usd: price,
                mcap_usd: r.get("flag_mcap")?,
                peak_x: r.get::<_, f64>("peak_price")? / price,
                now_x: now_x(price_usd, liquidity_usd, price, r.get("price_24h")?),
                x_24h: r.get::<_, Option<f64>>("price_24h")?.map(|p| p / price),
            })
        }
    };
    let mut row = Row {
        stats_at: r.get("stats_at")?,
        archived,
        logo: logo_path(r.get("has_logo")?, &address),
        website: r.get("website")?,
        twitter: r.get("twitter")?,
        telegram: r.get("telegram")?,
        symbol: clean_or_address(&r.get::<_, String>("symbol")?, &address),
        name: clean_or_address(&r.get::<_, String>("name")?, &address),
        address,
        dex: r.get::<_, Option<String>>("dex")?.map(dex_label),
        first_liq_at: r.get::<_, Option<i64>>("first_liq_at")?.filter(|_| !imported),
        status: r.get("status")?,
        imported,
        price_usd,
        mcap_usd: r.get("mcap_usd")?,
        liquidity_usd,
        volume_usd: r.get("volume_usd")?,
        swaps: r.get("swaps")?,
        buys: r.get("buys")?,
        quote_symbol: r.get::<_, Option<String>>("quote")?.and_then(|q| quote_symbol(&q)),
        // The wallets of imported tokens are never looked up.
        buyers: r.get::<_, Option<i64>>("buyers")?.filter(|_| !imported),
        sellers: r.get::<_, Option<i64>>("sellers")?.filter(|_| !imported),
        wallets_complete: r.get::<_, Option<bool>>("wallets_complete")?.filter(|_| !imported),
        change_5m: change(r.get::<_, Option<f64>>("price_5m")?.or(launch)),
        change_1h: change(r.get::<_, Option<f64>>("price_1h")?.or(launch)),
        change_6h: change(r.get::<_, Option<f64>>("price_6h")?.or(launch)),
        change_24h: change(r.get::<_, Option<f64>>("price_24h_ago")?.or(day_start)),
        risk: r.get::<_, Option<String>>("risk")?.and_then(|j| serde_json::from_str(&j).ok()),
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
        row.boosts = r.get::<_, f64>("boosts")? as i64;
        row.boost_ends_at = r.get("boost_ends_at")?;
    }
    Ok(row)
}

const TRENDING_TOP: usize = 10;
const TRENDING_MIN_WALLETS: i64 = 5;

fn trending_score(volume_1h: f64, wallets_1h: i64, boosts: i64) -> f64 {
    volume_1h.ln_1p() * (wallets_1h as f64).sqrt() * (1.0 + boosts.min(200) as f64 / 100.0)
}

/// Fills in the last hour and the ranks of the Trending bar: the best 10, then the other boosted ones. Leaves the order of `rows` alone.
fn add_trending(c: &Connection, now: i64, rows: &mut [Row]) -> Result<()> {
    let mut st = c.prepare_cached(
        "SELECT token, SUM(usd), COUNT(DISTINCT wallet) FROM swaps WHERE at > ?1 - 3600 AND at <= ?1 GROUP BY token",
    )?;
    let hour: HashMap<String, (f64, i64)> =
        st.query_map([now], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?.collect::<rusqlite::Result<_>>()?;
    let mut ranked = vec![];
    for row in rows {
        let (volume, wallets) = hour.get(&row.address).copied().unwrap_or_default();
        (row.volume_1h, row.wallets_1h) = (Some(volume), Some(wallets));
        if row.can_be_shown() && wallets >= TRENDING_MIN_WALLETS {
            ranked.push((trending_score(volume, wallets, row.boosts), row));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let shown = ranked.into_iter().enumerate().filter(|(i, (_, row))| *i < TRENDING_TOP || row.boosts > 0);
    for (rank, (_, (_, row))) in shown.enumerate() {
        row.trending_rank = Some(rank + 1);
    }
    Ok(())
}

async fn tokens(State(app): State<Arc<App>>) -> ApiResult<Response> {
    app.cached(&app.tokens, async |latest| {
        let now = now_of(latest);
        let with_boosts = app.ctx.cfg.boost_contract.is_some();
        let rows = app
            .db(move |c| {
                let sql = format!(
                    "{ROW_SQL} WHERE st.token IS NOT NULL AND t.first_liq_at >= ?1 - {DAY} ORDER BY t.first_liq_at DESC, t.address"
                );
                let mut st = c.prepare_cached(&sql)?;
                let mut rows =
                    st.query_map([now], |r| read_row(r, with_boosts))?.collect::<rusqlite::Result<Vec<_>>>()?;
                add_trending(c, now, &mut rows)?;
                Ok(rows)
            })
            .await?;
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

async fn logo(State(app): State<Arc<App>>, Path(address): Path<String>) -> ApiResult<Response> {
    let address = parse_address(&address)?;
    let png: Option<Vec<u8>> = app
        .db(move |c| {
            Ok(c.query_row("SELECT logo FROM profiles WHERE token = ?1", [&address], |r| r.get(0)).optional()?.flatten())
        })
        .await?;
    let png = png.ok_or(NOT_FOUND)?;
    Ok(([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "public, max-age=86400")], png).into_response())
}

fn parse_address(address: &str) -> ApiResult<String> {
    let valid = address.strip_prefix("0x").is_some_and(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    if !valid {
        return Err(ApiError::Client(StatusCode::BAD_REQUEST, "invalid address"));
    }
    Ok(address.to_lowercase())
}

#[derive(Serialize)]
struct Pool {
    id: String,
    dex: String,
    quote_symbol: Option<&'static str>,
}

#[derive(Serialize)]
struct Trade {
    at: i64,
    is_buy: bool,
    usd: f64,
    price_usd: f64,
    wallet: Option<String>,
    tx: String,
}

#[derive(Serialize)]
struct Detail {
    #[serde(flatten)]
    row: Row,
    pools: Vec<Pool>,
    trades: Vec<Trade>,
}

async fn token(State(app): State<Arc<App>>, Path(address): Path<String>) -> ApiResult<Json<Detail>> {
    let address = parse_address(&address)?;
    let now = now_of(*app.latest.borrow());
    let token = address.clone();
    let reopen = app.db(move |c| import::viewed(c, &token, wall_clock())).await?;
    if reopen {
        app.imports.start(&address);
    }
    let with_boosts = app.ctx.cfg.boost_contract.is_some();
    let detail = app
        .db(move |c| {
            let mut st = c.prepare_cached(&format!("{ROW_SQL} WHERE t.address = ?2"))?;
            let Some(row) = st.query_row((now, &address), |r| read_row(r, with_boosts)).optional()? else { return Ok(None) };
            let mut st =
                c.prepare_cached("SELECT id, dex, quote FROM pools WHERE token = ?1 ORDER BY created_block, id")?;
            let pools = st
                .query_map([&address], |r| {
                    Ok(Pool {
                        id: r.get(0)?,
                        dex: dex_label(r.get(1)?),
                        quote_symbol: quote_symbol(&r.get::<_, String>(2)?),
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let mut st = c.prepare_cached(
                "SELECT at, is_buy, usd, price_usd, wallet, tx FROM swaps WHERE token = ?1
                 ORDER BY block DESC, log_index DESC LIMIT 50",
            )?;
            let trades = st
                .query_map([&address], |r| {
                    Ok(Trade {
                        at: r.get(0)?,
                        is_buy: r.get(1)?,
                        usd: r.get(2)?,
                        price_usd: r.get(3)?,
                        wallet: r.get(4)?,
                        tx: r.get(5)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(Some(Detail { row, pools, trades }))
        })
        .await?;
    detail.map(Json).ok_or(NOT_FOUND)
}

/// The browser reads `state` whatever the HTTP status.
type ImportReply = (StatusCode, Json<Status>);

async fn read_import(state: State<Arc<App>>, address: Path<String>) -> ImportReply {
    import_reply(state, address, false).await
}

async fn start_import(state: State<Arc<App>>, address: Path<String>) -> ImportReply {
    import_reply(state, address, true).await
}

async fn import_reply(State(app): State<Arc<App>>, Path(address): Path<String>, start: bool) -> ImportReply {
    let Ok(address) = parse_address(&address) else {
        return (StatusCode::BAD_REQUEST, Json(import::State::NotFound.into()));
    };
    let token = address.clone();
    match app.db(move |c| import::is_ready(c, &token, wall_clock())).await {
        Ok(true) => (StatusCode::OK, Json(import::State::Ready.into())),
        Ok(false) if start => (StatusCode::OK, Json(app.imports.start(&address))),
        Ok(false) => match app.imports.get(&address) {
            Some(status) => (StatusCode::OK, Json(status)),
            // Nobody asked for it, or the server restarted since: "busy" makes the browser offer another try.
            None => (StatusCode::NOT_FOUND, Json(import::State::Busy.into())),
        },
        Err(e) => {
            tracing::error!("request failed: {e:#}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(import::State::Busy.into()))
        }
    }
}

#[derive(Deserialize)]
struct CandleQuery {
    tf: Option<String>,
}

#[derive(Serialize)]
struct Candle {
    time: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

async fn candles(
    State(app): State<Arc<App>>,
    Path(address): Path<String>,
    Query(query): Query<CandleQuery>,
) -> ApiResult<Json<Vec<Candle>>> {
    let address = parse_address(&address)?;
    let tf: i64 = match query.tf.as_deref() {
        Some("60") => 60,
        Some("300") => 300,
        Some("900") => 900,
        Some("3600") => 3600,
        Some("14400") => 14400,
        _ => return Err(ApiError::Client(StatusCode::BAD_REQUEST, "tf must be 60, 300, 900, 3600 or 14400")),
    };
    let candles = app
        .db(move |c| {
            let main_pool: Option<Option<String>> = c
                .prepare_cached(
                    "SELECT st.main_pool FROM tokens t LEFT JOIN stats st ON st.token = t.address WHERE t.address = ?1",
                )?
                .query_row([&address], |r| r.get(0))
                .optional()?;
            let Some(main_pool) = main_pool else { return Ok(None) };
            let mut st =
                c.prepare_cached("SELECT at, price_usd, usd FROM swaps WHERE pool = ?1 ORDER BY at, block, log_index")?;
            let mut rows = st.query([main_pool])?;
            let mut out: Vec<Candle> = vec![];
            while let Some(r) = rows.next()? {
                let (at, price, usd): (i64, f64, f64) = (r.get(0)?, r.get(1)?, r.get(2)?);
                let time = at - at % tf;
                match out.last_mut().filter(|c| c.time == time) {
                    Some(c) => {
                        c.high = c.high.max(price);
                        c.low = c.low.min(price);
                        c.close = price;
                        c.volume += usd;
                    }
                    None => out.push(Candle { time, open: price, high: price, low: price, close: price, volume: usd }),
                }
            }
            Ok(Some(out))
        })
        .await?;
    candles.map(Json).ok_or(NOT_FOUND)
}

#[derive(Serialize)]
struct RecordItem {
    address: String,
    logo: Option<String>,
    symbol: String,
    name: String,
    at: i64,
    mcap_usd: f64,
    peak_x: f64,
    now_x: Option<f64>,
    x_24h: Option<f64>,
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    let upper = *values.get(mid)?;
    Some(if values.len() % 2 == 1 { upper } else { (values[mid - 1] + upper) / 2.0 })
}

async fn record(State(app): State<Arc<App>>) -> ApiResult<Response> {
    app.cached(&app.record, async |_| {
        let items = app
            .db(|c| {
                let mut st = c.prepare_cached(
                    "SELECT f.token, t.symbol, t.name, f.at, f.mcap_usd, f.price_usd, f.peak_price, f.price_24h,
                       st.price_usd, st.liquidity_usd, pr.logo IS NOT NULL
                     FROM flags f JOIN tokens t ON t.address = f.token LEFT JOIN stats st ON st.token = f.token
                       LEFT JOIN profiles pr ON pr.token = f.token
                     ORDER BY f.at DESC, f.token",
                )?;
                let items = st.query_map([], |r| {
                    let address: String = r.get(0)?;
                    let price: f64 = r.get(5)?;
                    Ok(RecordItem {
                        logo: logo_path(r.get(10)?, &address),
                        symbol: clean_or_address(&r.get::<_, String>(1)?, &address),
                        name: clean_or_address(&r.get::<_, String>(2)?, &address),
                        address,
                        at: r.get(3)?,
                        mcap_usd: r.get(4)?,
                        peak_x: r.get::<_, f64>(6)? / price,
                        now_x: now_x(r.get(8)?, r.get(9)?, price, r.get(7)?),
                        x_24h: r.get::<_, Option<f64>>(7)?.map(|p| p / price),
                    })
                })?;
                Ok(items.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?;
        // (peak, value after 24 h) of the final flags.
        let finals: Vec<(f64, f64)> = items.iter().filter_map(|i| Some((i.peak_x, i.x_24h?))).collect();
        let rate = |hit: fn(&(f64, f64)) -> bool| {
            (!finals.is_empty()).then(|| finals.iter().filter(|f| hit(f)).count() as f64 / finals.len() as f64)
        };
        Ok(serde_json::to_vec(&json!({
            "total": items.len(),
            "final_count": finals.len(),
            "reached_2x": rate(|(peak, _)| *peak >= 2.0),
            "median_peak_x": median(finals.iter().map(|f| f.0).collect()),
            "median_24h_x": median(finals.iter().map(|f| f.1).collect()),
            "lost_90": rate(|(_, x_24h)| *x_24h <= 0.1),
            "items": items,
        }))?)
    })
    .await
}

#[derive(Serialize)]
struct BoostItem {
    token: String,
    symbol: Option<String>,
    logo: Option<String>,
    payer: String,
    usd: f64,
    boosts: i64,
    at: i64,
    ends_at: i64,
    tx: String,
}

/// What one transaction paid for; empty until the server has read it. The page waits for its own payment with this:
/// `recent` can move past it.
async fn boost_payment(State(app): State<Arc<App>>, Path(tx): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    if app.ctx.cfg.boost_contract.is_none() {
        return Ok(Json(json!([])));
    }
    let (tx, now) = (tx.to_lowercase(), now_of(*app.latest.borrow()));
    let paid = app
        .db(move |c| {
            let mut st = c.prepare_cached("SELECT token, boosts, IFNULL(ends_at > ?2, 0) FROM boosts WHERE tx = ?1 ORDER BY log_index")?;
            let rows = st.query_map((tx, now), |r| {
                Ok(json!({ "token": r.get::<_, String>(0)?, "boosts": r.get::<_, i64>(1)?, "active": r.get::<_, bool>(2)? }))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await?;
    Ok(Json(json!(paid)))
}

async fn boosts(State(app): State<Arc<App>>) -> ApiResult<Response> {
    let (Some(contract), Some(treasury)) = (&app.ctx.cfg.boost_contract, &app.treasury) else {
        return Ok(Json(json!({ "enabled": false })).into_response());
    };
    app.cached(&app.boosts, async |_| {
        let (count, usd, okb, recent) = app
            .db(|c| {
                let (count, usd, okb): (i64, f64, f64) = c.query_row(
                    "SELECT COUNT(*), TOTAL(usd), TOTAL(CAST(amount AS REAL)) / 1e18 FROM boosts",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
                // Without the payments that bought nothing: 20 of a few cents would push all others out.
                let mut st = c.prepare_cached(
                    "SELECT b.token, t.symbol, pr.logo IS NOT NULL, b.payer, b.usd, b.boosts, b.at, b.ends_at, b.tx
                     FROM boosts b LEFT JOIN tokens t ON t.address = b.token LEFT JOIN profiles pr ON pr.token = b.token
                     WHERE b.boosts > 0 ORDER BY b.block DESC, b.log_index DESC LIMIT 20",
                )?;
                let recent = st.query_map([], |r| {
                    let token: String = r.get(0)?;
                    Ok(BoostItem {
                        symbol: r.get::<_, Option<String>>(1)?.map(|s| clean_or_address(&s, &token)),
                        logo: logo_path(r.get(2)?, &token),
                        token,
                        payer: r.get(3)?,
                        usd: r.get(4)?,
                        boosts: r.get(5)?,
                        at: r.get(6)?,
                        ends_at: r.get(7)?,
                        tx: r.get(8)?,
                    })
                })?;
                Ok((count, usd, okb, recent.collect::<rusqlite::Result<Vec<_>>>()?))
            })
            .await?;
        let pack = |boosts: i64| json!({ "boosts": boosts, "usd": boosts, "hours": boost::hours(boosts) });
        Ok(serde_json::to_vec(&json!({
            "enabled": true,
            "contract": contract,
            "treasury": treasury,
            "chain_id": 196,
            "okb_usd": Some(*app.ctx.okb_usd.borrow()).filter(|p| *p > 0.0),
            "usd_per_boost": 1,
            "packs": boost::PACKS.map(pack),
            "golden_from": 200,
            "total_usd": usd,
            "total_okb": okb,
            "count": count,
            "recent": recent,
        }))?)
    })
    .await
}

/// A watch channel holds only the newest tick, so a slow client skips ticks instead of falling behind.
async fn events(State(app): State<Arc<App>>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let ticks = WatchStream::from_changes(app.latest.clone()).filter_map(|latest| {
        let (block, now) = latest?;
        let data = json!({ "block": block, "now": now, "lag_secs": lag_secs(now) });
        Some(Ok(Event::default().event("tick").data(data.to_string())))
    });
    Sse::new(ticks).keep_alive(KeepAlive::default())
}

/// The frontend build. Debug builds read it from disk, so that a new `npm run build` shows without a rebuild.
#[derive(rust_embed::RustEmbed)]
#[folder = "web/dist"]
struct Dist;

/// Content and content type.
type File = (Cow<'static, [u8]>, String);

async fn static_file(uri: Uri) -> Response {
    file_response(uri.path(), |path| {
        let file = Dist::get(path)?;
        let content_type = file.metadata.mimetype().to_string();
        Some((file.data, content_type))
    })
}

fn file_response(path: &str, load: impl Fn(&str) -> Option<File>) -> Response {
    let respond = |(data, content_type): File| ([(header::CONTENT_TYPE, content_type)], data).into_response();
    if path == "/api" || path.starts_with("/api/") {
        return NOT_FOUND.into_response();
    }
    let file = load(path.trim_start_matches('/'));
    if path.starts_with("/assets/") {
        // Names contain a content hash. A miss must not be index.html: the browser would run it as a script.
        return match file {
            Some(file) => {
                ([(header::CACHE_CONTROL, "public, max-age=31536000, immutable")], respond(file)).into_response()
            }
            None => NOT_FOUND.into_response(),
        };
    }
    match file.or_else(|| load("index.html")) {
        Some(file) => respond(file),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            "The frontend has not been built. Run: cd web && npm ci && npm run build, then build the server again.\n",
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, db::Db, rpc::Rpc};
    use rusqlite::params;
    use serde_json::Value;

    const NOW: i64 = 1_800_000_000; // a whole minute
    const A: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    struct Server {
        url: String,
        db: Db,
        tick: watch::Sender<Latest>,
        _okb: watch::Sender<f64>,
    }

    const CONTRACT: &str = "0xcccccccccccccccccccccccccccccccccccccccc";

    /// The router on a real socket, after a tick at NOW.
    async fn server() -> Server {
        server_with(None).await
    }

    async fn server_with(boost_contract: Option<&str>) -> Server {
        let cfg = Config {
            rpc_urls: vec![],
            db_path: String::new(),
            okx: None,
            min_liq: 10_000.0,
            min_buyers: 40,
            min_sellers: 10,
            max_age_h: 6.0,
            backfill_blocks: 0,
            watch_liq: 1_000.0,
            listen: String::new(),
            boost_contract: boost_contract.map(str::to_string),
        };
        let treasury = boost_contract.map(|_| "0xsafe".to_string());
        let db = Db::memory();
        let (okb, okb_usd) = watch::channel(50.0);
        let (tick, latest) = watch::channel(Some((100, NOW)));
        let ctx = Ctx { cfg: Arc::new(cfg), db: db.clone(), rpc: Rpc::new(vec!["http://unused".into()]), okb_usd };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router(ctx, latest, Arc::default(), treasury)).await });
        Server { url, db, tick, _okb: okb }
    }

    impl Server {
        async fn get(&self, path: &str) -> reqwest::Response {
            reqwest::get(format!("{}{path}", self.url)).await.unwrap()
        }
        async fn json(&self, path: &str) -> Value {
            let res = self.get(path).await;
            assert_eq!(res.status(), 200, "{path}");
            res.json().await.unwrap()
        }
        fn exec(&self, sql: &str, params: impl rusqlite::Params) {
            self.db.with(|c| Ok(c.execute(sql, params)?)).unwrap();
        }
        fn token(&self, address: &str, symbol: &str, first_liq_at: i64) {
            self.exec(
                "INSERT INTO tokens (address, symbol, name, decimals, total_supply, first_liq_at) VALUES (?1, ?2, ?2, 18, '1', ?3)",
                params![address, symbol, first_liq_at],
            );
        }
        fn stats(&self, address: &str, price: f64, liquidity: f64) {
            self.exec(
                "INSERT INTO stats VALUES (?1, 0, ?2, 'uni_v3', ?3, 5000, ?4, 700, 9, 5, 4, 3, 0)",
                params![address, format!("main{address}"), price, liquidity],
            );
        }
        fn swap(&self, pool: &str, address: &str, at: i64, log_index: i64, price: f64) {
            self.exec(
                "INSERT INTO swaps VALUES (?1, ?2, ?3, ?3, ?4, ?5, 1, 10, ?6, NULL, NULL, NULL)",
                params![format!("tx{pool}{at}"), log_index, at, pool, address, price],
            );
        }
        /// Pays `usd` at `at`, for 24 h.
        fn boost(&self, token: &str, at: i64, usd: i64) {
            let enough = usd >= 10;
            self.exec(
                "INSERT INTO boosts VALUES ((SELECT 'b' || COUNT(*) FROM boosts), 0, ?2, ?2, ?1, '0xpayer', '500000000000000000', ?3, ?4, ?5)",
                params![token, at, usd, if enough { usd } else { 0 }, enough.then_some(at + DAY)],
            );
        }
        /// `wallets` buyers in the last hour, $10 each.
        fn traders(&self, address: &str, wallets: i64) {
            for i in 0..wallets {
                self.exec(
                    "INSERT INTO swaps VALUES (?1, ?2, 1, ?3, ?4, ?1, 1, 10, 1, ?5, NULL, NULL)",
                    params![address, 1000 + i, NOW - 60, format!("main{address}"), format!("w{i}")],
                );
            }
        }
        fn next_tick(&self) {
            self.tick.send_modify(|t| *t = t.map(|(b, n)| (b + 1, n)));
        }
        fn flag(&self, address: &str, at: i64, peak: f64, price_24h: Option<f64>) {
            self.exec(
                "INSERT INTO flags (token, at, price_usd, mcap_usd, liquidity_usd, buyers, sellers, peak_price, price_24h, final_at)
                 VALUES (?1, ?2, 2.0, 4000, 20000, 41, 11, ?3, ?4, ?5)",
                params![address, at, peak, price_24h, price_24h.map(|_| at + DAY)],
            );
        }
    }

    #[tokio::test]
    async fn token_rows() {
        let s = server().await;
        let main = format!("main{A}");
        s.token(A, "AAA", NOW - 7200);
        s.stats(A, 4.0, 20_000.0);
        s.flag(A, NOW - 100, 6.0, None);
        s.exec("UPDATE tokens SET risk = '{\"honeypot\":false,\"top10_pct\":33.5}' WHERE address = ?1", [A]);
        s.swap(&main, A, NOW - 3601, 0, 1.0);
        s.swap(&main, A, NOW - 301, 0, 9.0);
        s.swap(&main, A, NOW - 301, 1, 2.0); // later in the same second
        s.swap("other", A, NOW - 300, 0, 777.0);
        s.swap(&main, A, NOW - 10, 0, 4.0);
        s.token(B, "BBB", NOW - 60);
        s.stats(B, 1.0, 500.0);
        s.token("0xold", "OLD", NOW - DAY - 1);
        s.stats("0xold", 1.0, 500.0);
        s.token("0xnostats", "NOS", NOW - 5);

        let v = s.json("/api/tokens").await;
        assert_eq!((&v["now"], &v["block"], &v["okb_usd"]), (&json!(NOW), &json!(100), &json!(50.0)));
        assert!(v["lag_secs"].is_i64());
        assert_eq!(v["limits"], json!({ "min_liq": 10000.0, "min_buyers": 40, "min_sellers": 10, "max_age_h": 6.0 }));
        let rows = v["tokens"].as_array().unwrap();
        assert_eq!(rows.iter().map(|r| r["symbol"].as_str().unwrap()).collect::<Vec<_>>(), ["BBB", "AAA"]);
        let mut risk = serde_json::to_value(Risk::default()).unwrap();
        risk["honeypot"] = json!(false);
        risk["top10_pct"] = json!(33.5);
        assert_eq!(
            rows[1],
            json!({
                "address": A, "symbol": "AAA", "name": "AAA", "dex": "Uniswap V3", "first_liq_at": NOW - 7200,
                "status": "watching", "imported": false, "price_usd": 4.0, "mcap_usd": 5000.0, "liquidity_usd": 20000.0, "volume_usd": 700.0,
                "swaps": 9, "buyers": 4, "sellers": 3, "wallets_complete": false,
                "stats_at": 0, "archived": false, "logo": null, "website": null, "twitter": null, "telegram": null, "buys": 5, "quote_symbol": null, "change_6h": 300.0, "change_24h": 300.0, "change_5m": 100.0, "change_1h": 300.0, "spark": [1.0, 2.0, 4.0], "risk": risk,
                "flag": { "at": NOW - 100, "price_usd": 2.0, "mcap_usd": 4000.0, "peak_x": 3.0, "now_x": 2.0, "x_24h": null },
                "boosts": 0, "boost_ends_at": null, "volume_1h": 40.0, "wallets_1h": 0, "trending_rank": null,
            })
        );
        for key in ["change_5m", "change_1h", "risk", "flag"] {
            assert_eq!(rows[0][key], Value::Null, "{key}");
        }
        assert_eq!(rows[0]["spark"], json!([]));
    }

    #[tokio::test]
    async fn boosts_add_up_and_expire_one_by_one() {
        let s = server_with(Some(CONTRACT)).await;
        s.token(A, "AAA", NOW - 60);
        s.stats(A, 1.0, 1_000.0);
        s.boost(A, NOW - DAY, 500); // ends right now
        s.boost(A, NOW - 100, 10);
        s.boost(A, NOW - 50, 60);
        s.boost(A, NOW - 10, 9);
        s.boost(B, NOW, 200);
        let boosts = async || {
            let feed = s.json("/api/tokens").await["tokens"][0].clone();
            let page = s.json(&format!("/api/tokens/{A}")).await;
            assert_eq!((&feed["boosts"], &feed["boost_ends_at"]), (&page["boosts"], &page["boost_ends_at"]));
            (feed["boosts"].as_i64().unwrap(), feed["boost_ends_at"].as_i64())
        };
        assert_eq!(boosts().await, (70, Some(NOW - 50 + DAY)));

        for (hide, show) in [
            ("UPDATE stats SET liquidity_usd = 999", "UPDATE stats SET liquidity_usd = 1000"),
            ("UPDATE tokens SET status = 'blocked'", "UPDATE tokens SET status = 'flagged'"),
            ("UPDATE tokens SET risk = '{\"honeypot\":true}'", "UPDATE tokens SET risk = '{\"honeypot\":false}'"),
            ("UPDATE tokens SET risk = '{\"cannot_buy\":true}'", "UPDATE tokens SET risk = NULL"),
            ("UPDATE tokens SET risk = '{\"cannot_sell_all\":true}'", "UPDATE tokens SET risk = '{\"mintable\":true}'"),
        ] {
            s.exec(hide, []);
            s.next_tick();
            assert_eq!(boosts().await, (0, None), "{hide}");
            s.exec(show, []);
            s.next_tick();
            assert_eq!(boosts().await.0, 70, "{show}");
        }
        s.exec("UPDATE tokens SET first_liq_at = ?1", [NOW - DAY - 1]);
        let v = s.json(&format!("/api/tokens/{A}")).await;
        assert_eq!((&v["archived"], &v["boosts"]), (&json!(true), &json!(0)));
    }

    #[tokio::test]
    async fn boosts_page() {
        let s = server_with(Some(CONTRACT)).await;
        let v = s.json("/api/boosts").await;
        assert_eq!(
            v,
            json!({
                "enabled": true, "contract": CONTRACT, "treasury": "0xsafe", "chain_id": 196, "okb_usd": 50.0, "usd_per_boost": 1,
                "packs": [{ "boosts": 10, "usd": 10, "hours": 12 }, { "boosts": 50, "usd": 50, "hours": 24 }, { "boosts": 200, "usd": 200, "hours": 24 }],
                "golden_from": 200, "total_usd": 0.0, "total_okb": 0.0, "count": 0, "recent": [],
            })
        );
        s.token(A, "A\u{202e}AA", NOW - 60);
        (0..20).for_each(|i| s.boost(A, NOW - 100 + i, 10));
        s.boost(B, NOW - 50, 25);
        s.boost(A, NOW - 40, 3);
        assert_eq!(s.json("/api/boosts").await["count"], 0, "cached until the next tick");
        s.next_tick();
        let v = s.json("/api/boosts").await;
        assert_eq!((&v["count"], &v["total_usd"], &v["total_okb"]), (&json!(22), &json!(228.0), &json!(11.0)));
        let recent = v["recent"].as_array().unwrap();
        assert_eq!(recent.len(), 20);
        assert_eq!(
            recent[0],
            json!({ "token": B, "symbol": null, "logo": null, "payer": "0xpayer", "usd": 25.0, "boosts": 25, "at": NOW - 50, "ends_at": NOW - 50 + DAY, "tx": "b20" })
        );
        assert_eq!((&recent[1]["symbol"], &recent[1]["tx"]), (&json!("AAA"), &json!("b19")));

        // b0 is number 21: gone from the list, still found by itself. In capitals too, as some wallets write a hash.
        assert!(recent.iter().all(|x| x["tx"] != "b0"));
        assert_eq!(s.json("/api/boosts/B0").await, json!([{ "token": A, "boosts": 10, "active": true }]));
        // b21 bought nothing. b0 ends at the same second as the clock, then before it, while others go on.
        assert_eq!(s.json("/api/boosts/b21").await, json!([{ "token": A, "boosts": 0, "active": false }]));
        for (ends, active) in [(NOW + 1, true), (NOW, false), (NOW - 1, false)] {
            s.exec("UPDATE boosts SET ends_at = ?1 WHERE tx = 'b0'", [ends]);
            assert_eq!(s.json("/api/boosts/b0").await, json!([{ "token": A, "boosts": 10, "active": active }]), "{ends}");
        }
        assert_eq!(s.json("/api/boosts/b99").await, json!([]));
    }

    /// Whatever is still in the table from when the feature was on.
    #[tokio::test]
    async fn no_boosts_without_a_contract() {
        let s = server().await;
        s.token(A, "AAA", NOW - 60);
        s.stats(A, 1.0, 5_000.0);
        s.boost(A, NOW, 200);
        assert_eq!(s.json("/api/boosts").await, json!({ "enabled": false }));
        assert_eq!(s.json("/api/boosts/b0").await, json!([]));
        assert_eq!(s.json("/api/tokens").await["tokens"][0]["boosts"], 0);
        assert_eq!(s.json(&format!("/api/tokens/{A}")).await["boost_ends_at"], Value::Null);
    }

    #[test]
    fn trending_score_formula() {
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} {b}");
        let plain = (1001f64).ln() * 3.0;
        close(trending_score(1000.0, 9, 0), plain);
        close(trending_score(1000.0, 9, 10), plain * 1.1);
        close(trending_score(1000.0, 9, 50), plain * 1.5);
        close(trending_score(1000.0, 9, 200), plain * 3.0);
        close(trending_score(1000.0, 9, 5000), plain * 3.0);
        close(trending_score(0.0, 9, 200), 0.0);
    }

    fn address(i: i64) -> String {
        format!("0x{i:040}")
    }

    /// (address, rank) in the order of the feed.
    async fn ranks(s: &Server) -> Vec<(String, Option<u64>)> {
        let v = s.json("/api/tokens").await;
        let row = |r: &Value| (r["address"].as_str().unwrap().to_string(), r["trending_rank"].as_u64());
        v["tokens"].as_array().unwrap().iter().map(row).collect()
    }

    /// Tokens 1 to 14, the oldest first, each with more traders than the one before it.
    async fn market(boost_contract: Option<&str>) -> Server {
        let s = server_with(boost_contract).await;
        for i in 1..=14 {
            s.token(&address(i), "T", NOW - 1000 + i);
            s.stats(&address(i), 1.0, 5_000.0);
            s.traders(&address(i), 5 + i);
        }
        s
    }

    #[tokio::test]
    async fn boosted_tokens_follow_after_the_top_10() {
        for contract in [None, Some(CONTRACT)] {
            let s = market(contract).await;
            let rank = |i: i64| (15 - i <= 10).then_some(15 - i as u64);
            let plain: Vec<_> = (1..=14).rev().map(|i| (address(i), rank(i))).collect();
            assert_eq!(ranks(&s).await, plain);
            if contract.is_none() {
                continue;
            }
            // Not enough for the top 10, for either of them.
            s.boost(&address(1), NOW, 10);
            s.boost(&address(2), NOW, 10);
            s.next_tick();
            let after = ranks(&s).await;
            assert_eq!(after[..12], plain[..12]);
            assert_eq!(after[12..], [(address(2), Some(11)), (address(1), Some(12))]);
            // Triples the score: first place, and the last of the ten drops out.
            s.boost(&address(3), NOW, 200);
            s.next_tick();
            let after = ranks(&s).await;
            assert!(after.iter().map(|r| &r.0).eq(plain.iter().map(|r| &r.0)), "same order in the feed");
            let of = |i: i64| after[14 - i as usize].1;
            assert_eq!((of(3), of(14), of(6), of(5)), (Some(1), Some(2), Some(10), None));
            assert_eq!((of(2), of(1)), (Some(11), Some(12)));
        }
    }

    #[tokio::test]
    async fn who_may_be_in_the_trending_bar() {
        let s = market(Some(CONTRACT)).await;
        let top = address(14);
        s.boost(&top, NOW, 200);
        let rank = async || {
            s.next_tick();
            ranks(&s).await.into_iter().find(|r| r.0 == top).unwrap().1
        };
        assert_eq!(rank().await, Some(1));
        for (hide, show) in [
            ("UPDATE stats SET liquidity_usd = 999 WHERE token = ?1", "UPDATE stats SET liquidity_usd = 1000 WHERE token = ?1"),
            ("UPDATE tokens SET status = 'blocked' WHERE address = ?1", "UPDATE tokens SET status = 'watching' WHERE address = ?1"),
            ("UPDATE tokens SET risk = '{\"honeypot\":true}' WHERE address = ?1", "UPDATE tokens SET risk = NULL WHERE address = ?1"),
            // Four known wallets; the others have not been looked up.
            ("UPDATE swaps SET wallet = NULL WHERE token = ?1 AND log_index > 1003", "UPDATE swaps SET wallet = log_index WHERE token = ?1"),
            ("UPDATE swaps SET at = at - 3540 WHERE token = ?1", "UPDATE swaps SET at = at + 1 WHERE token = ?1"),
        ] {
            s.exec(hide, [&top]);
            assert_eq!(rank().await, None, "{hide}");
            s.exec(show, [&top]);
            assert_eq!(rank().await, Some(1), "{show}");
        }
        let v = s.json("/api/tokens").await;
        assert_eq!((&v["tokens"][0]["volume_1h"], &v["tokens"][0]["wallets_1h"]), (&json!(190.0), &json!(19)));
        assert_eq!(s.json(&format!("/api/tokens/{top}")).await["trending_rank"], Value::Null);
    }

    /// All a boost may change in the API are the boost fields and the trending rank.
    #[tokio::test]
    async fn boosts_change_no_list_and_no_record() {
        let s = market(Some(CONTRACT)).await;
        s.flag(&address(4), NOW - 100, 6.0, None);
        s.flag(&address(9), NOW - 200, 6.0, None);
        let read = async || {
            let mut feed = s.json("/api/tokens").await;
            for row in feed["tokens"].as_array_mut().unwrap() {
                for key in ["boosts", "boost_ends_at", "trending_rank"] {
                    row.as_object_mut().unwrap().remove(key).unwrap();
                }
            }
            feed["lag_secs"] = Value::Null; // wall clock
            feed["block"] = Value::Null;
            (feed, s.json("/api/record").await)
        };
        let before = read().await;
        for i in [1, 4, 7] {
            s.boost(&address(i), NOW, 1000);
        }
        s.next_tick();
        assert_eq!(s.json("/api/tokens").await["tokens"][13]["boosts"], 1000);
        assert_eq!(read().await, before);
    }

    #[tokio::test]
    async fn body_is_shared_until_the_next_tick() {
        let s = server().await;
        assert_eq!(s.json("/api/tokens").await["tokens"], json!([]));
        s.token(A, "AAA", NOW - 60);
        s.stats(A, 1.0, 500.0);
        assert_eq!(s.json("/api/tokens").await["tokens"], json!([]));
        s.tick.send_replace(Some((105, NOW + 5)));
        assert_eq!(s.json("/api/tokens").await["tokens"][0]["address"], A);
    }

    #[tokio::test]
    async fn before_the_first_tick() {
        let s = server().await;
        s.tick.send_replace(None);
        let v = s.json("/api/tokens").await;
        assert_eq!((&v["block"], &v["lag_secs"]), (&Value::Null, &Value::Null));
    }

    #[tokio::test]
    async fn spark_keeps_the_last_30_traded_minutes() {
        let s = server().await;
        s.token(A, "AAA", NOW - 7200);
        s.stats(A, 1.0, 5_000.0);
        for i in 0..40 {
            s.swap(&format!("main{A}"), A, NOW - 120 * (40 - i), 0, i as f64);
        }
        let expected: Vec<f64> = (10..40).map(f64::from).collect();
        assert_eq!(s.json("/api/tokens").await["tokens"][0]["spark"], json!(expected));
    }

    #[tokio::test]
    async fn hostile_text() {
        assert_eq!(clean("  A\u{202e}B\n\u{200b}C\u{2066}\u{0}\t灯笼 🚀 "), "ABC灯笼 🚀");
        assert_eq!(clean(&"灯".repeat(40)), "灯".repeat(32));
        let s = server().await;
        s.token(A, "\u{200b}\u{202e}\n", NOW - 60);
        s.stats(A, 1.0, 500.0);
        s.flag(A, NOW, 2.0, None);
        s.token(B, "<img src=x>\u{202e}", NOW - 70);
        s.stats(B, 1.0, 500.0);
        let v = s.json("/api/tokens").await;
        assert_eq!(v["tokens"][0]["symbol"], "0xaaaaaaaa");
        assert_eq!(v["tokens"][1]["name"], "<img src=x>");
        assert_eq!(s.json("/api/record").await["items"][0]["name"], "0xaaaaaaaa");
    }

    #[tokio::test]
    async fn token_detail() {
        let s = server().await;
        s.token(A, "AAA", NOW - 7200);
        s.exec("INSERT INTO pools (id, token, quote, quote_is_0, dex, created_block) VALUES ('p1', ?1, ?2, 1, 'potato_v2', 1)", [A, NATIVE]);
        let v = s.json(&format!("/api/tokens/{}", A.to_uppercase().replace("0X", "0x"))).await;
        for key in ["dex", "price_usd", "swaps", "wallets_complete", "change_5m", "flag"] {
            assert!(v.as_object().unwrap().contains_key(key) && v[key].is_null(), "{key}");
        }
        assert_eq!(v["pools"], json!([{ "id": "p1", "dex": "PotatoSwap", "quote_symbol": "OKB" }]));
        for i in 0..60 {
            s.swap("p1", A, NOW - 60 + i, 0, 1.0);
        }
        let v = s.json(&format!("/api/tokens/{A}")).await;
        assert_eq!(v["address"], A);
        assert_eq!(v["trades"].as_array().unwrap().len(), 50);
        let tx = format!("txp1{}", NOW - 1);
        assert_eq!(
            v["trades"][0],
            json!({ "at": NOW - 1, "is_buy": true, "usd": 10.0, "price_usd": 1.0, "wallet": null, "tx": tx })
        );
    }

    #[tokio::test]
    async fn candles_from_the_main_pool() {
        let s = server().await;
        s.token(A, "AAA", NOW - 7200);
        s.token(B, "BBB", NOW - 7200);
        s.stats(A, 1.0, 5_000.0);
        let main = format!("main{A}");
        for (at, log_index, price) in
            [(0, 0, 5.0), (0, 1, 3.0), (30, 0, 8.0), (59, 0, 6.0), (60, 0, 7.0), (300, 0, 2.0)]
        {
            s.swap(&main, A, NOW + at, log_index, price);
        }
        s.swap("other", A, NOW + 1, 0, 999.0);
        let v = s.json(&format!("/api/tokens/{A}/candles?tf=60")).await;
        let candle = |time, open, high, low, close, volume| json!({ "time": NOW + time, "open": open, "high": high, "low": low, "close": close, "volume": volume });
        let last = candle(300, 2.0, 2.0, 2.0, 2.0, 10.0);
        assert_eq!(v, json!([candle(0, 5.0, 8.0, 3.0, 6.0, 40.0), candle(60, 7.0, 7.0, 7.0, 7.0, 10.0), last]));
        let v = s.json(&format!("/api/tokens/{A}/candles?tf=300")).await;
        assert_eq!(v, json!([candle(0, 5.0, 8.0, 3.0, 7.0, 50.0), last]));
        assert_eq!(s.json(&format!("/api/tokens/{B}/candles?tf=900")).await, json!([]));
    }

    #[tokio::test]
    async fn archived_tokens_show_no_live_changes() {
        let s = server().await;
        for (address, flagged) in [(A, false), (B, true)] {
            s.token(address, "T", NOW - 3 * DAY);
            s.stats(address, 4.0, 20_000.0);
            s.swap(&format!("main{address}"), address, NOW - 400, 0, 4.0);
            s.swap(&format!("main{address}"), address, NOW - 5, 0, 8.0);
            if flagged {
                s.flag(address, NOW - 2 * DAY, 6.0, Some(5.0));
            }
            let v = s.json(&format!("/api/tokens/{address}")).await;
            assert_eq!((&v["archived"], &v["price_usd"], &v["change_5m"]), (&json!(true), &json!(4.0), &Value::Null));
            assert_eq!(v["stats_at"], json!(0));
        }
        assert_eq!(s.json(&format!("/api/tokens/{B}")).await["flag"]["x_24h"], json!(2.5));
        // An open flag is still followed, however old the token is.
        const C: &str = "0xcccccccccccccccccccccccccccccccccccccccc";
        s.token(C, "C", NOW - DAY - 100);
        s.stats(C, 4.0, 20_000.0);
        s.flag(C, NOW - 100, 6.0, None);
        assert_eq!(s.json(&format!("/api/tokens/{C}")).await["archived"], json!(false));
    }

    /// A at price 8, imported and looked at just now, with trades at these ages.
    async fn imported(ages: &[(i64, f64)]) -> Server {
        let s = server().await;
        s.token(A, "AAA", 0);
        s.exec("UPDATE tokens SET status = 'imported', viewed_at = ?1", [wall_clock()]);
        s.stats(A, 8.0, 20_000.0);
        for (age, price) in ages {
            s.swap(&format!("main{A}"), A, NOW - age, 0, *price);
        }
        s
    }

    #[tokio::test]
    async fn imported_tokens_are_only_on_their_own_page() {
        let s = imported(&[(10, 8.0)]).await;
        assert_eq!(s.json("/api/tokens").await["tokens"], json!([]));
        assert_eq!(s.json("/api/record").await["items"], json!([]));
        let v = s.json(&format!("/api/tokens/{A}")).await;
        assert_eq!((&v["imported"], &v["archived"], &v["price_usd"]), (&json!(true), &json!(false), &json!(8.0)));
        for key in ["first_liq_at", "buyers", "sellers", "wallets_complete", "flag"] {
            assert!(v.as_object().unwrap().contains_key(key) && v[key].is_null(), "{key}");
        }
    }

    #[tokio::test]
    async fn changes_of_imported_tokens_need_their_history() {
        let s = imported(&[(80_000, 1.0), (22_000, 2.0), (4_000, 4.0), (10, 8.0)]).await;
        let changes = async || {
            let v = s.json(&format!("/api/tokens/{A}")).await;
            ["change_5m", "change_1h", "change_6h", "change_24h"].map(|k| v[k].as_f64())
        };
        // `swap` uses the time as the block. Loaded back to 2 h ago, 5 h ago, 7 h ago; the older trade is from before a gap.
        s.exec("UPDATE tokens SET gap_from = ?1, gap_to = ?2", [NOW - 70_000, NOW - 1_800]);
        assert_eq!(changes().await, [None; 4]);
        s.exec("UPDATE tokens SET gap_to = ?1", [NOW - 7_200]);
        assert_eq!(changes().await, [Some(100.0), Some(100.0), None, None]);
        s.exec("UPDATE tokens SET gap_to = ?1", [NOW - 25_000]);
        assert_eq!(changes().await, [Some(100.0), Some(100.0), Some(300.0), None]);
        // Complete: the oldest stored trade stands for 24 h ago.
        s.exec("UPDATE tokens SET gap_from = NULL, gap_to = NULL", []);
        assert_eq!(changes().await, [Some(100.0), Some(100.0), Some(300.0), Some(700.0)]);

        // All trades within the last hour: no "since the first trade" for the shorter periods.
        s.exec("DELETE FROM swaps WHERE at < ?1", [NOW - 3_000]);
        s.swap(&format!("main{A}"), A, NOW - 200, 0, 4.0);
        assert_eq!(changes().await, [None, None, None, Some(100.0)]);
    }

    #[tokio::test]
    async fn import_replies_always_have_a_state() {
        let s = imported(&[(10, 8.0)]).await;
        let ask = async |post: bool, address: &str| {
            let url = format!("{}/api/import/{address}", s.url);
            let http = reqwest::Client::new();
            let res = if post { http.post(url) } else { http.get(url) }.send().await.unwrap();
            (res.status().as_u16(), res.json::<Value>().await.unwrap())
        };
        let state = |state: &str| json!({ "state": state, "progress": null });
        assert_eq!(ask(true, "0x12").await, (400, state("not_found")));
        assert_eq!(ask(false, "0x12").await, (400, state("not_found")));
        assert_eq!(ask(true, A).await, (200, state("ready")));
        // Reading never starts one.
        assert_eq!(ask(false, B).await, (404, state("busy")));
        assert_eq!(ask(false, B).await, (404, state("busy")));
        assert_eq!(ask(true, &B.to_uppercase().replace("0X", "0x")).await, (200, state("queued")));
        assert_eq!(ask(false, B).await, (200, state("queued")));

        // Opening the page of a token that is no longer followed starts the import of what is missing.
        s.exec("UPDATE tokens SET viewed_at = NULL, gap_from = 5", []);
        assert_eq!(s.json(&format!("/api/tokens/{A}")).await["archived"], json!(true));
        assert_eq!(ask(false, A).await, (200, state("queued")));
    }

    #[tokio::test]
    async fn record_numbers() {
        let s = server().await;
        let next_tick = || s.tick.send_modify(|t| *t = t.map(|(b, n)| (b + 1, n + 1)));
        // The flag price is 2.0.
        s.token("t0", "T0", 0);
        s.stats("t0", 3.0, 999.0);
        s.flag("t0", NOW, 10.0, None);
        let v = s.json("/api/record").await;
        assert_eq!((&v["total"], &v["final_count"]), (&json!(1), &json!(0)));
        for key in ["reached_2x", "median_peak_x", "median_24h_x", "lost_90"] {
            assert_eq!(v[key], Value::Null, "{key}");
        }
        assert_eq!(
            v["items"][0],
            json!({ "address": "t0", "logo": null, "symbol": "T0", "name": "T0", "at": NOW, "mcap_usd": 4000.0, "peak_x": 5.0, "now_x": 0.0, "x_24h": null })
        );

        for (i, (peak, end)) in [(4.0, 0.2), (2.0, 0.0), (8.0, 6.0)].into_iter().enumerate() {
            let address = format!("t{}", i + 1);
            s.token(&address, &address, 0);
            s.flag(&address, NOW - DAY - i as i64, peak, Some(end));
        }
        s.stats("t1", 3.0, 50_000.0); // left over from when it was followed
        next_tick();
        let v = s.json("/api/record").await;
        assert_eq!((&v["total"], &v["final_count"]), (&json!(4), &json!(3)));
        assert_eq!((&v["median_peak_x"], &v["median_24h_x"]), (&json!(2.0), &json!(0.1)));
        assert_eq!((&v["reached_2x"], &v["lost_90"]), (&json!(2.0 / 3.0), &json!(2.0 / 3.0)));
        assert_eq!((&v["items"][1]["address"], &v["items"][1]["now_x"]), (&json!("t1"), &Value::Null));

        s.token("t4", "t4", 0);
        s.flag("t4", NOW - 2 * DAY, 3.0, Some(1.0));
        next_tick();
        let v = s.json("/api/record").await;
        assert_eq!((&v["median_peak_x"], &v["median_24h_x"]), (&json!(1.75), &json!(0.3)));
        assert_eq!((&v["reached_2x"], &v["lost_90"]), (&json!(0.5), &json!(0.5)));
    }

    #[tokio::test]
    async fn bad_requests() {
        let s = server().await;
        s.token(A, "AAA", NOW);
        for (path, status) in [
            (format!("/api/tokens/{B}"), 404),
            (format!("/api/tokens/{B}/candles?tf=60"), 404),
            ("/api/nope".into(), 404),
            ("/api/tokens/0x12".into(), 400),
            (format!("/api/tokens/{}g", &A[..41]), 400),
            ("/api/tokens/nope/candles?tf=60".into(), 400),
            (format!("/api/tokens/{A}/candles"), 400),
            (format!("/api/tokens/{A}/candles?tf=61"), 400),
        ] {
            let res = s.get(&path).await;
            assert_eq!(res.status(), status, "{path}");
            assert!(res.json::<Value>().await.unwrap()["error"].is_string(), "{path}");
        }
    }

    #[tokio::test]
    async fn static_files() {
        let dist = |path: &str| {
            let (body, content_type) = match path {
                "index.html" => ("<html>", "text/html"),
                "favicon.svg" => ("<svg>", "image/svg+xml"),
                "assets/index-abc.js" => ("js", "text/javascript"),
                _ => return None,
            };
            Some((body.as_bytes().into(), content_type.to_string()))
        };
        for (path, status, content_type, immutable) in [
            ("/", 200, "text/html", false),
            ("/index.html", 200, "text/html", false),
            ("/token/0x1", 200, "text/html", false),
            ("/favicon.svg", 200, "image/svg+xml", false),
            ("/assets/index-abc.js", 200, "text/javascript", true),
            ("/assets/index-old.js", 404, "application/json", false),
            ("/api/nope", 404, "application/json", false),
        ] {
            let res = file_response(path, dist);
            assert_eq!(res.status(), status, "{path}");
            assert_eq!(res.headers()["content-type"], content_type, "{path}");
            let cache = res.headers().get("cache-control").map(|v| v.to_str().unwrap());
            assert_eq!(cache, immutable.then_some("public, max-age=31536000, immutable"), "{path}");
        }

        let res = file_response("/", |_| None);
        assert_eq!(res.status(), 503);
        let body = axum::body::to_bytes(res.into_body(), 1000).await.unwrap();
        assert!(body.starts_with(b"The frontend has not been built"));
        assert_eq!(file_response("/assets/index-abc.js", |_| None).status(), 404);
    }

    /// Whatever the state of web/dist.
    #[tokio::test]
    async fn common_headers() {
        let s = server().await;
        for path in ["/", "/assets/missing.js", "/api/record", "/api/nope"] {
            let res = s.get(path).await;
            let header = |name: &str| res.headers()[name].to_str().unwrap();
            assert!(header("content-security-policy").starts_with("default-src 'self'"));
            assert!(!header("content-security-policy").contains("unsafe"));
            assert_eq!(header("x-content-type-options"), "nosniff");
            assert_eq!(header("referrer-policy"), "no-referrer");
            assert_eq!(header("cache-control"), "no-cache", "{path}");
        }
    }

    #[tokio::test]
    async fn sse_ticks() {
        let s = server().await;
        let mut res = s.get("/api/events").await;
        assert_eq!(res.headers()["content-type"], "text/event-stream");
        s.tick.send_replace(Some((105, NOW + 5)));
        let chunk = String::from_utf8(res.chunk().await.unwrap().unwrap().to_vec()).unwrap();
        assert!(chunk.starts_with("event: tick\ndata: {"), "{chunk}");
        let data: Value = serde_json::from_str(chunk.split_once("data: ").unwrap().1.trim()).unwrap();
        assert_eq!((&data["block"], &data["now"]), (&json!(105), &json!(NOW + 5)));
        assert!(data["lag_secs"].is_i64());
    }
}

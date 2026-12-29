//! The JSON API, the event stream and the embedded web app.
mod assets;
mod boosts;
mod candles;
mod error;
mod events;
mod imports;
mod record;
#[cfg(test)]
mod tests;
mod text;
mod tokens;

use crate::{Ctx, boost, ingest::import::Imports, types::Tick};
use anyhow::{Context, Result, bail};
use axum::{
    Router,
    body::Bytes,
    http::{HeaderName, HeaderValue, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::get,
};
use error::{ApiError, ApiResult};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, broadcast, watch};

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
        .route("/api/tokens", get(tokens::tokens))
        .route("/api/tokens/{address}", get(tokens::token))
        .route("/api/tokens/{address}/candles", get(candles::candles))
        .route("/api/import/{address}", get(imports::read_import).post(imports::start_import))
        .route("/api/logo/{address}", get(tokens::logo))
        .route("/api/record", get(record::record))
        .route("/api/boosts", get(boosts::boosts))
        .route("/api/boosts/{tx}", get(boosts::boost_payment))
        .route("/api/events", get(events::events))
        .fallback(assets::static_file)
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

impl App {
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

fn parse_address(address: &str) -> ApiResult<String> {
    let valid = address.strip_prefix("0x").is_some_and(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    if !valid {
        return Err(ApiError::Client(StatusCode::BAD_REQUEST, "invalid address"));
    }
    Ok(address.to_lowercase())
}

//! Boosts and the ranks of the Trending bar. See docs/boost.md.
use super::{
    App,
    error::ApiResult,
    now_of,
    text::clean_or_address,
    tokens::{TokenRow, logo_path},
};
use crate::boost;
use anyhow::Result;
use axum::{
    Json,
    extract::{Path, State},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::json;
use sqlx::{PgConnection, Row, postgres::PgRow};
use std::{collections::HashMap, sync::Arc};

const TRENDING_TOP: usize = 10;
const TRENDING_MIN_WALLETS: i64 = 5;

pub(super) fn trending_score(volume_1h: f64, wallets_1h: i64, boosts: i64) -> f64 {
    volume_1h.ln_1p() * (wallets_1h as f64).sqrt() * (1.0 + boosts.min(200) as f64 / 100.0)
}

/// Fills in the last hour and the ranks of the Trending bar: the best 10, then the other boosted ones. Leaves the order of `rows` alone.
pub(super) async fn add_trending(c: &mut PgConnection, now: i64, rows: &mut [TokenRow]) -> Result<()> {
    let hour: Vec<(String, f64, i64)> = sqlx::query_as(
        "SELECT token, SUM(usd), COUNT(DISTINCT wallet) FROM swaps WHERE at > $1 - 3600 AND at <= $1 GROUP BY token",
    )
    .bind(now)
    .fetch_all(c)
    .await?;
    let hour: HashMap<String, (f64, i64)> =
        hour.into_iter().map(|(token, volume, wallets)| (token, (volume, wallets))).collect();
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

fn read_item(r: &PgRow) -> sqlx::Result<BoostItem> {
    let token: String = r.try_get("token")?;
    Ok(BoostItem {
        symbol: r.try_get::<Option<&str>, _>("symbol")?.map(|s| clean_or_address(s, &token)),
        logo: logo_path(r.try_get("has_logo")?, &token),
        token,
        payer: r.try_get("payer")?,
        usd: r.try_get("usd")?,
        boosts: r.try_get("boosts")?,
        at: r.try_get("at")?,
        ends_at: r.try_get("ends_at")?,
        tx: r.try_get("tx")?,
    })
}

/// What one transaction paid for; empty until the server has read it. The page waits for its own payment with this:
/// `recent` can move past it.
pub(super) async fn boost_payment(
    State(app): State<Arc<App>>,
    Path(tx): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    if app.ctx.cfg.boost_contract.is_none() {
        return Ok(Json(json!([])));
    }
    let (tx, now) = (tx.to_lowercase(), now_of(*app.latest.borrow()));
    let paid: Vec<(String, i64, bool)> = sqlx::query_as(
        "SELECT token, boosts, COALESCE(ends_at > $2, false) FROM boosts WHERE tx = $1 ORDER BY log_index",
    )
    .bind(tx)
    .bind(now)
    .fetch_all(&mut *app.ctx.db.conn().await?)
    .await?;
    let paid = paid
        .into_iter()
        .map(|(token, boosts, active)| json!({ "token": token, "boosts": boosts, "active": active }))
        .collect();
    Ok(Json(paid))
}

pub(super) async fn boosts(State(app): State<Arc<App>>) -> ApiResult<Response> {
    let (Some(contract), Some(treasury)) = (&app.ctx.cfg.boost_contract, &app.treasury) else {
        return Ok(Json(json!({ "enabled": false })).into_response());
    };
    app.cached(&app.boosts, async |_| {
        let mut tx = app.ctx.db.snapshot().await?;
        let (count, usd, okb): (i64, f64, f64) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(SUM(usd), 0), COALESCE(SUM(amount::float8), 0) / 1e18 FROM boosts",
        )
        .fetch_one(&mut *tx)
        .await?;
        // Without the payments that bought nothing: 20 of a few cents would push all others out.
        let recent = sqlx::query(
            "SELECT b.token, t.symbol, pr.logo IS NOT NULL AS has_logo, b.payer, b.usd, b.boosts, b.at, b.ends_at, b.tx
             FROM boosts b LEFT JOIN tokens t ON t.address = b.token LEFT JOIN profiles pr ON pr.token = b.token
             WHERE b.boosts > 0 ORDER BY b.block DESC, b.log_index DESC LIMIT 20",
        )
        .fetch_all(&mut *tx)
        .await?;
        let recent = recent.iter().map(read_item).collect::<sqlx::Result<Vec<_>>>()?;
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

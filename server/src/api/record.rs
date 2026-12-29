use super::{
    App,
    error::ApiResult,
    text::clean_or_address,
    tokens::{logo_path, now_x},
};
use axum::{extract::State, response::Response};
use serde::Serialize;
use serde_json::json;
use sqlx::{Row, postgres::PgRow};
use std::sync::Arc;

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

fn read_item(r: &PgRow) -> sqlx::Result<RecordItem> {
    let address: String = r.try_get("token")?;
    let price: f64 = r.try_get("price_usd")?;
    let price_24h: Option<f64> = r.try_get("price_24h")?;
    Ok(RecordItem {
        logo: logo_path(r.try_get("has_logo")?, &address),
        symbol: clean_or_address(r.try_get("symbol")?, &address),
        name: clean_or_address(r.try_get("name")?, &address),
        address,
        at: r.try_get("at")?,
        mcap_usd: r.try_get("mcap_usd")?,
        peak_x: r.try_get::<f64, _>("peak_price")? / price,
        now_x: now_x(r.try_get("price_now")?, r.try_get("liquidity_usd")?, price, price_24h),
        x_24h: price_24h.map(|p| p / price),
    })
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    let upper = *values.get(mid)?;
    Some(if values.len() % 2 == 1 { upper } else { (values[mid - 1] + upper) / 2.0 })
}

pub(super) async fn record(State(app): State<Arc<App>>) -> ApiResult<Response> {
    app.cached(&app.record, async |_| {
        let rows = sqlx::query(
            "SELECT f.token, t.symbol, t.name, f.at, f.mcap_usd, f.price_usd, f.peak_price, f.price_24h,
               st.price_usd AS price_now, st.liquidity_usd, pr.logo IS NOT NULL AS has_logo
             FROM flags f JOIN tokens t ON t.address = f.token LEFT JOIN stats st ON st.token = f.token
               LEFT JOIN profiles pr ON pr.token = f.token
             ORDER BY f.at DESC, f.token",
        )
        .fetch_all(&mut *app.ctx.db.conn().await?)
        .await?;
        let items = rows.iter().map(read_item).collect::<sqlx::Result<Vec<_>>>()?;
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

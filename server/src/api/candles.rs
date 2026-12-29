use super::{
    App,
    error::{ApiError, ApiResult, NOT_FOUND},
    parse_address,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Deserialize)]
pub(super) struct CandleQuery {
    tf: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Candle {
    time: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

pub(super) async fn candles(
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
    let mut tx = app.ctx.db.snapshot().await?;
    let main_pool: Option<Option<String>> = sqlx::query_scalar(
        "SELECT st.main_pool FROM tokens t LEFT JOIN stats st ON st.token = t.address WHERE t.address = $1",
    )
    .bind(&address)
    .fetch_optional(&mut *tx)
    .await?;
    let swaps: Vec<(i64, f64, f64)> =
        sqlx::query_as("SELECT at, price_usd, usd FROM swaps WHERE pool = $1 ORDER BY at, block, log_index")
            .bind(main_pool.ok_or(NOT_FOUND)?)
            .fetch_all(&mut *tx)
            .await?;
    let mut candles: Vec<Candle> = vec![];
    for (at, price, usd) in swaps {
        let time = at - at % tf;
        match candles.last_mut().filter(|c| c.time == time) {
            Some(c) => {
                c.high = c.high.max(price);
                c.low = c.low.min(price);
                c.close = price;
                c.volume += usd;
            }
            None => candles.push(Candle { time, open: price, high: price, low: price, close: price, volume: usd }),
        }
    }
    Ok(Json(candles))
}

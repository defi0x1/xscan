use super::{App, lag_secs};
use anyhow::Result;
use axum::{
    extract::State,
    response::{
        Sse,
        sse::{Event, KeepAlive},
    },
};
use serde_json::json;
use std::{convert::Infallible, sync::Arc};
use tokio_stream::{Stream, StreamExt, wrappers::WatchStream};

/// A watch channel holds only the newest tick, so a slow client skips ticks instead of falling behind.
pub(super) async fn events(State(app): State<Arc<App>>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let ticks = WatchStream::from_changes(app.latest.clone()).filter_map(|latest| {
        let (block, now) = latest?;
        let data = json!({ "block": block, "now": now, "lag_secs": lag_secs(now) });
        Some(Ok(Event::default().event("tick").data(data.to_string())))
    });
    Sse::new(ticks).keep_alive(KeepAlive::default())
}

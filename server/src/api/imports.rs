use super::{App, parse_address, wall_clock};
use crate::ingest::import::{self, Status};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use std::sync::Arc;

/// The browser reads `state` whatever the HTTP status.
pub(super) type ImportReply = (StatusCode, Json<Status>);

pub(super) async fn read_import(state: State<Arc<App>>, address: Path<String>) -> ImportReply {
    import_reply(state, address, false).await
}

pub(super) async fn start_import(state: State<Arc<App>>, address: Path<String>) -> ImportReply {
    import_reply(state, address, true).await
}

async fn import_reply(State(app): State<Arc<App>>, Path(address): Path<String>, start: bool) -> ImportReply {
    let Ok(address) = parse_address(&address) else {
        return (StatusCode::BAD_REQUEST, Json(import::State::NotFound.into()));
    };
    match import::is_ready(&app.ctx.db, &address, wall_clock()).await {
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

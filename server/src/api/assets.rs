use super::error::NOT_FOUND;
use axum::{
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use std::borrow::Cow;

/// The frontend build. Debug builds read it from disk, so that a new `npm run build` shows without a rebuild.
#[derive(rust_embed::RustEmbed)]
#[folder = "../web/dist"]
struct Dist;

/// Content and content type.
pub(super) type File = (Cow<'static, [u8]>, String);

pub(super) async fn static_file(uri: Uri) -> Response {
    file_response(uri.path(), |path| {
        let file = Dist::get(path)?;
        let content_type = file.metadata.mimetype().to_string();
        Some((file.data, content_type))
    })
}

pub(super) fn file_response(path: &str, load: impl Fn(&str) -> Option<File>) -> Response {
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

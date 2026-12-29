use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

pub(super) enum ApiError {
    Client(StatusCode, &'static str),
    Internal(anyhow::Error),
}

pub(super) const NOT_FOUND: ApiError = ApiError::Client(StatusCode::NOT_FOUND, "not found");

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

pub(super) type ApiResult<T> = std::result::Result<T, ApiError>;

//! HTTP API error mapping matching OpenAPI `ErrorResponse`.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;

/// OpenAPI error response JSON body (`{ "error": "..." }`).
#[derive(Debug, Serialize)]
pub struct ErrorBody {
    /// Human-readable error message.
    pub error: String,
}

/// Typed server error rendered as JSON over HTTP.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// Malformed request parameters or payload (`400 Bad Request`).
    #[error("{0}")]
    BadRequest(String),
    /// Missing/invalid/revoked credentials or bearer token (`401 Unauthorized`).
    #[error("{0}")]
    Unauthorized(String),
    /// Entity does not exist or is not owned by the caller (`404 Not Found`).
    #[error("{0}")]
    NotFound(String),
    /// Duplicate username, non-empty delete guard, etc. (`409 Conflict`).
    #[error("{0}")]
    Conflict(String),
    /// Database error (`500 Internal Server Error`).
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    /// Internal failure (`500 Internal Server Error`).
    #[error("{0}")]
    Internal(String),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::Db(_) | Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (
            status,
            Json(ErrorBody {
                error: self.to_string(),
            }),
        )
            .into_response()
    }
}

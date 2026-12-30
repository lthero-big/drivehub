use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use drivehub_storage::StorageError;
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
    pub error_code: Option<String>,
    pub retry_after_secs: Option<u64>,
}

/// Tuple-style constructor preserved for call-site ergonomics across API modules.
#[allow(non_snake_case)]
pub fn ApiError(status: StatusCode, message: String) -> ApiError {
    ApiError {
        status,
        message,
        error_code: None,
        retry_after_secs: None,
    }
}

#[derive(Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
}

impl ApiError {
    pub fn bad(msg: impl Into<String>) -> Self {
        ApiError(StatusCode::BAD_REQUEST, msg.into())
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        ApiError(StatusCode::NOT_FOUND, msg.into())
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        ApiError(StatusCode::FORBIDDEN, msg.into())
    }
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.error_code = Some(code.into());
        self
    }
    pub fn rate_limited(
        code: impl Into<String>,
        msg: impl Into<String>,
        retry_after_secs: u64,
    ) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: msg.into(),
            error_code: Some(code.into()),
            retry_after_secs: Some(retry_after_secs.max(1)),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut resp = (
            self.status,
            Json(ErrorBody {
                error: self.message,
                code: None,
                error_code: self.error_code,
                retry_after_secs: self.retry_after_secs,
            }),
        )
            .into_response();
        if let Some(secs) = self.retry_after_secs {
            if let Ok(val) = HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, val);
            }
        }
        resp
    }
}

impl From<StorageError> for ApiError {
    fn from(e: StorageError) -> Self {
        match e {
            StorageError::NotFound(m) => ApiError(StatusCode::NOT_FOUND, format!("not found: {m}")),
            StorageError::AlreadyExists(m) => {
                ApiError(StatusCode::CONFLICT, format!("already exists: {m}"))
            }
            StorageError::Unsupported(m) => {
                ApiError(StatusCode::NOT_IMPLEMENTED, format!("unsupported: {m}"))
            }
            StorageError::Config(m) => {
                ApiError(StatusCode::BAD_REQUEST, format!("invalid config: {m}"))
            }
            StorageError::RateLimited {
                code,
                message,
                retry_after_secs,
            } => ApiError::rate_limited(code, message, retry_after_secs),
            StorageError::Backend(m) => ApiError(StatusCode::BAD_GATEWAY, format!("backend: {m}")),
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("db: {e}"))
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

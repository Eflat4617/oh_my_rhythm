use std::fmt;

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};
use rhythm_device_sync::wire::{ErrorBody, ErrorCode};

/// A refused request: the protocol's error code and an English message for
/// the device's logs. A message never carries user text or a secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    /// How long until the request may be tried again: sent as
    /// `Retry-After` (seconds, rounded up) with a 429.
    pub retry_after_ms: Option<i64>,
}

impl ApiError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retry_after_ms: None,
        }
    }

    /// The same refusal with a `Retry-After` of `ms`.
    #[must_use]
    pub fn retry_after(mut self, ms: i64) -> Self {
        self.retry_after_ms = Some(ms.max(1));
        self
    }

    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
    }

    /// The server failed; the cause is logged where it happened.
    #[must_use]
    pub fn internal() -> Self {
        Self::new(ErrorCode::Internal, "the server failed")
    }

    /// A SQLite failure: logged by its codes (never its text, which can
    /// quote a value), answered as `internal`.
    #[must_use]
    pub fn sqlite(error: &rusqlite::Error) -> Self {
        log_sqlite(error);
        Self::internal()
    }

    #[must_use]
    pub fn status(&self) -> u16 {
        self.code.status()
    }

    /// The answer: `{code, message}` with the code's status.
    #[must_use]
    pub fn into_response(self) -> Response<Body> {
        let status = self.status();
        let retry_after = self.retry_after_ms;
        let body = ErrorBody {
            code: self.code,
            message: self.message,
        };
        let mut response = crate::http::json_response(status, &body);
        if let Some(ms) = retry_after {
            let seconds = (ms.max(1) + 999) / 1000;
            if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
        }
        response
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.status(), self.message)
    }
}

impl std::error::Error for ApiError {}

/// Logs a SQLite failure by its result codes.
pub fn log_sqlite(error: &rusqlite::Error) {
    match error {
        rusqlite::Error::SqliteFailure(failure, _) => tracing::error!(
            target: "rhythm_sync::store",
            sqlite_code = ?failure.code,
            extended_code = failure.extended_code,
            "database failure"
        ),
        other => tracing::error!(
            target: "rhythm_sync::store",
            kind = %sqlite_error_kind(other),
            "database failure"
        ),
    }
}

/// A short, value-free name for a rusqlite error.
fn sqlite_error_kind(error: &rusqlite::Error) -> &'static str {
    match error {
        rusqlite::Error::QueryReturnedNoRows => "no rows",
        rusqlite::Error::InvalidColumnType(..) => "column type",
        rusqlite::Error::FromSqlConversionFailure(..) => "conversion",
        rusqlite::Error::IntegralValueOutOfRange(..) => "out of range",
        _ => "other",
    }
}

/// `Cache-Control: no-store` on every answer: some carry a token or a code.
pub(crate) fn no_store() -> (header::HeaderName, HeaderValue) {
    (header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
}

pub(crate) fn status_code(status: u16) -> StatusCode {
    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

//! Errors returned to API clients, and the extractors that turn bad input into them.

use axum::Json;
use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use skills_core::{BoxError, WriteError};
use skills_store::ContentMissing;
use skills_store::blob::Unavailable;

use super::dto::{ErrorBody, ErrorDetail};

/// An error returned to API clients.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "bad_request",
            message: message.into(),
        }
    }
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: message.into(),
        }
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "forbidden",
            message: message.into(),
        }
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: message.into(),
        }
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "conflict",
            message: message.into(),
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "invalid",
            message: message.into(),
        }
    }
    pub fn internal(err: impl std::fmt::Display) -> Self {
        tracing::error!(error = %err, "internal error");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal",
            message: "internal error".into(),
        }
    }
    /// Object storage is unreachable or failing. The request can be retried later.
    pub fn storage_unavailable(err: impl std::fmt::Display) -> Self {
        tracing::warn!(error = %err, "object storage unavailable");
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "storage_unavailable",
            message: "object storage is temporarily unavailable; retry later".into(),
        }
    }
    /// The metadata names content that object storage does not hold. This is data loss, not an
    /// outage, so retrying will not help. The message names the file and digest, so the caller can
    /// delete the file and write it again.
    pub fn content_missing(missing: &ContentMissing) -> Self {
        tracing::error!(error = %missing, "content missing from object storage");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "content_missing",
            message: format!(
                "the content of {} ({}) is missing from storage, so its record has no bytes to \
                 return. Delete the file and write it again; for SKILL.md, delete the skill and \
                 create it again.",
                missing.file, missing.digest
            ),
        }
    }
}

impl ApiError {
    /// An error for a request the framework could not read, such as malformed JSON or a
    /// query string that does not parse.
    fn rejected(status: StatusCode, message: String) -> Self {
        let code = if status == StatusCode::UNPROCESSABLE_ENTITY {
            "invalid"
        } else {
            "bad_request"
        };
        Self {
            status,
            code,
            message,
        }
    }
}

/// `Json` whose rejections use the error envelope instead of plain text.
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    Json<T>: FromRequest<S, Rejection = axum::extract::rejection::JsonRejection>,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(ApiJson(value)),
            Err(rejection) => Err(ApiError::rejected(
                rejection.status(),
                rejection.body_text(),
            )),
        }
    }
}

/// `Query` whose rejections use the error envelope instead of plain text.
pub struct ApiQuery<T>(pub T);

impl<S, T> FromRequestParts<S> for ApiQuery<T>
where
    S: Send + Sync,
    Query<T>: FromRequestParts<S, Rejection = axum::extract::rejection::QueryRejection>,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(value)) => Ok(ApiQuery(value)),
            Err(rejection) => Err(ApiError::rejected(
                rejection.status(),
                rejection.body_text(),
            )),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            error: ErrorDetail {
                code: self.code.to_string(),
                message: self.message,
            },
        };
        (self.status, Json(body)).into_response()
    }
}

impl From<WriteError> for ApiError {
    fn from(err: WriteError) -> Self {
        match err {
            WriteError::UnknownSkill(_) | WriteError::UnknownFile(_) => {
                ApiError::not_found(err.to_string())
            }
            WriteError::AlreadyExists(_) | WriteError::Conflict { .. } => {
                ApiError::conflict(err.to_string())
            }
            WriteError::Managed(_) => ApiError::conflict(err.to_string()),
            WriteError::Invalid(_) => ApiError::invalid(err.to_string()),
            WriteError::UploadInterrupted => ApiError::bad_request(err.to_string()),
            WriteError::Backend(e) => ApiError::from(e),
        }
    }
}

impl From<skills_core::auth::KeyError> for ApiError {
    fn from(err: skills_core::auth::KeyError) -> Self {
        use skills_core::auth::KeyError;
        match err {
            KeyError::Invalid(message) => ApiError::invalid(message),
            KeyError::Exists(name) => {
                ApiError::conflict(format!("a key named {name:?} already exists"))
            }
            KeyError::Backend(message) => ApiError::internal(message),
        }
    }
}

impl From<BoxError> for ApiError {
    fn from(err: BoxError) -> Self {
        if err.is::<Unavailable>() {
            return ApiError::storage_unavailable(err);
        }
        if err.is::<WriteError>() {
            return match err.downcast::<WriteError>() {
                Ok(write_error) => ApiError::from(*write_error),
                Err(other) => ApiError::internal(other),
            };
        }
        match err.downcast::<ContentMissing>() {
            Ok(missing) => ApiError::content_missing(&missing),
            Err(other) => ApiError::internal(other),
        }
    }
}

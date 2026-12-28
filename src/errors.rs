//! Stable API errors that do not expose DICOMweb credentials, URLs, or response bodies.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;

use crate::pacs::PacsError;

#[derive(Debug, Serialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    code: &'static str,
    message: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<ErrorDetails>,
}

#[derive(Debug, Serialize)]
struct ErrorDetails {
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
}

#[derive(Debug)]
pub(crate) struct ApiError {
    pub(crate) status: StatusCode,
    code: &'static str,
    pub(crate) message: &'static str,
    details: Option<ErrorDetails>,
}

impl ApiError {
    pub(crate) fn bad_request() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "The request parameters are invalid.",
        )
    }

    pub(crate) fn forbidden(reason: &'static str, request_id: Option<String>) -> Self {
        let mut error = Self::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Access to this resource is not allowed.",
        );
        error.details = Some(ErrorDetails { reason, request_id });
        error
    }

    pub(crate) fn not_found() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "The requested resource was not found.",
        )
    }

    pub(crate) fn upstream(error: PacsError) -> Self {
        match error {
            PacsError::Timeout => Self::new(
                StatusCode::GATEWAY_TIMEOUT,
                "upstream_timeout",
                "The PACS request timed out.",
            ),
            PacsError::ResponseTooLarge => Self::new(
                StatusCode::BAD_GATEWAY,
                "upstream_response_too_large",
                "The PACS response exceeded the configured limit.",
            ),
            PacsError::InvalidResponse => Self::new(
                StatusCode::BAD_GATEWAY,
                "invalid_upstream_response",
                "The PACS returned an invalid response.",
            ),
            PacsError::UpstreamUnavailable => Self::new(
                StatusCode::BAD_GATEWAY,
                "pacs_unavailable",
                "The PACS request could not be completed.",
            ),
            PacsError::Cancelled => Self::new(
                StatusCode::REQUEST_TIMEOUT,
                "request_cancelled",
                "The PACS request was cancelled.",
            ),
            PacsError::UnsupportedContentType => Self::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_content_type",
                "The requested encapsulated content type is not supported.",
            ),
        }
    }

    fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
            details: None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorEnvelope {
                error: ErrorBody {
                    code: self.code,
                    message: self.message,
                    details: self.details,
                },
            }),
        )
            .into_response()
    }
}

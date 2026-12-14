//! [`Rejection`]: why an HTTP receiver refused a request body.

use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};

/// A request body an HTTP receiver couldn't turn into metrics. Its `Display` is
/// the response body, so each message says what the sender should fix.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Rejection {
    /// OTLP/HTTP sent as something other than protobuf.
    #[error("syphon accepts OTLP/HTTP as application/x-protobuf")]
    UnsupportedMediaType,
    /// Not valid snappy.
    #[error("body is not snappy-compressed: {0}")]
    Snappy(#[source] snap::Error),
    /// Snappy that would decode past the body limit.
    #[error("snappy body decodes to {0} bytes, over the {limit} byte limit", limit = crate::http::BODY_LIMIT)]
    TooLarge(usize),
    /// Not a valid protobuf message of the expected type.
    #[error("body is not a valid protobuf message: {0}")]
    Protobuf(#[from] prost::DecodeError),
    /// Not valid OpenMetrics or Prometheus text. The parser's error isn't a
    /// `std::error::Error`, so only its message is kept.
    #[error("body is not valid exposition text: {0}")]
    Exposition(String),
}

impl From<openmetrics_parser::ParseError> for Rejection {
    fn from(err: openmetrics_parser::ParseError) -> Self {
        Self::Exposition(err.to_string())
    }
}

impl Rejection {
    fn status(&self) -> StatusCode {
        match self {
            Self::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Snappy(_) | Self::Protobuf(_) | Self::Exposition(_) => StatusCode::BAD_REQUEST,
        }
    }
}

impl IntoResponse for Rejection {
    /// The sender's mistake, not ours: logged at debug, answered in plain text.
    fn into_response(self) -> Response {
        tracing::debug!(error = %self, "request rejected");
        (
            self.status(),
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            format!("{self}\n"),
        )
            .into_response()
    }
}

//! OpenMetrics or Prometheus text pushed over HTTP (POST or PUT, any path).
//!
//! The `Content-Type` picks the parser: `application/openmetrics-text` is
//! OpenMetrics, anything else is Prometheus text 0.0.4. Parsing is in
//! [`crate::format::openmetrics`].

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    routing::any,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{Publisher, receiver_error, rejection::Rejection};
use crate::{
    Error,
    format::openmetrics::{self, Format},
    metric,
};

pub(super) async fn serve(
    listen: String,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let listener = TcpListener::bind(&listen)
        .await
        .map_err(receiver_error("openmetrics", &listen))?;
    tracing::info!(receiver = "openmetrics", %listen, "receiver listening");
    let app = Router::new().fallback(any(push)).with_state(publisher);
    crate::http::serve(listener, app, shutdown)
        .await
        .map_err(receiver_error("openmetrics", &listen))
}

async fn push(
    State(publisher): State<Publisher>,
    headers: HeaderMap,
    body: String,
) -> Result<StatusCode, Rejection> {
    let format = if headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/openmetrics-text"))
    {
        Format::OpenMetrics
    } else {
        Format::Prometheus
    };
    let metrics = openmetrics::parse(&body, format, metric::now())?;
    publisher.publish(metrics).await;
    Ok(StatusCode::NO_CONTENT)
}

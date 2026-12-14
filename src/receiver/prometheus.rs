//! Prometheus remote write 1.0 over HTTP. Decoding is in [`crate::format::prometheus`].

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::StatusCode,
    routing::{any, get},
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{Publisher, receiver_error, rejection::Rejection};
use crate::{Error, format::prometheus};

const INFO: &str = "syphon: Prometheus remote write receiver. POST snappy-compressed WriteRequests to any path.\n\
see https://prometheus.io/docs/prometheus/latest/configuration/configuration/#remote_write\n";

pub(super) async fn serve(
    listen: String,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let listener = TcpListener::bind(&listen)
        .await
        .map_err(receiver_error("prometheus", &listen))?;
    tracing::info!(receiver = "prometheus", %listen, "receiver listening");
    let app = Router::new()
        .route("/", get(async || INFO))
        .fallback(any(write))
        .with_state(publisher);
    crate::http::serve(listener, app, shutdown)
        .await
        .map_err(receiver_error("prometheus", &listen))
}

async fn write(State(publisher): State<Publisher>, body: Bytes) -> Result<StatusCode, Rejection> {
    let request = prometheus::decode(&body, crate::http::BODY_LIMIT)?;
    publisher.publish(prometheus::metrics(request)).await;
    Ok(StatusCode::NO_CONTENT)
}

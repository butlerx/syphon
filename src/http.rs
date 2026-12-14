//! What every HTTP server in syphon shares: the tower-http layers and serving
//! until shutdown.

use std::{io, time::Duration};

use axum::{Router, extract::DefaultBodyLimit, http::StatusCode};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower_http::{
    catch_panic::CatchPanicLayer, decompression::RequestDecompressionLayer,
    limit::RequestBodyLimitLayer, timeout::TimeoutLayer,
};

/// Largest request body accepted, after decompression.
pub(crate) const BODY_LIMIT: usize = 16 * 1024 * 1024;

/// A request that takes longer than this, slow client included, gets a 408.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Serve `router` on `listener` with the shared layers until `shutdown`.
pub(crate) async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: CancellationToken,
) -> io::Result<()> {
    // The last layer added runs first on the request. Outermost first:
    // decompression → body limit → catch panic → timeout, the guide's order with
    // decompression added outside the limit.
    let app = router
        // Innermost: a 408 after TIMEOUT covers the handler reading the body,
        // so a slow sender can't hold the connection.
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            TIMEOUT,
        ))
        // A handler panic (the OpenMetrics parser on bad input) is a 500, not a
        // dropped connection.
        .layer(CatchPanicLayer::new())
        // A 413 over BODY_LIMIT. axum's own 2 MiB extractor limit would undercut it.
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT))
        .layer(DefaultBodyLimit::disable())
        // Outermost, so the limit counts decoded bytes and a small gzip body can't
        // expand without bound. Encodings it doesn't know (remote write's snappy)
        // pass through to the handler.
        .layer(RequestDecompressionLayer::new().pass_through_unaccepted(true));
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
}

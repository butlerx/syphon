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
///
/// Layers, outermost first:
/// - a 408 after `TIMEOUT`
/// - a 500, not a dropped connection, if a handler panics
/// - gzip and deflate request bodies decoded; other encodings (remote write's
///   snappy) pass through to the handler
/// - a 413 for bodies over `BODY_LIMIT` once decoded, so a small gzip body can't
///   expand without bound
pub(crate) async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let app = router
        // axum's own 2 MiB extractor limit would undercut BODY_LIMIT.
        .layer(DefaultBodyLimit::disable())
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT))
        .layer(RequestDecompressionLayer::new().pass_through_unaccepted(true))
        .layer(CatchPanicLayer::new())
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            TIMEOUT,
        ));
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
}

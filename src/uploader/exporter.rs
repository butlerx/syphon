//! Serve the latest value of each series on `/metrics` for Prometheus to scrape.

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, header},
    routing::get,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::Sink;
use crate::{
    Error,
    metric::Metric,
    openmetrics::{Format, exposition},
};

/// The latest sample of each series, keyed by its graphite series name.
type Latest = Arc<Mutex<HashMap<String, (Arc<Metric>, Instant)>>>;

pub(crate) struct Exporter {
    latest: Latest,
}

impl Exporter {
    /// Bind `listen` now, so a taken port fails start-up, and serve until shutdown.
    pub(crate) async fn bind(
        listen: &str,
        expire: Duration,
        shutdown: CancellationToken,
    ) -> Result<Self, Error> {
        let listener = TcpListener::bind(listen)
            .await
            .map_err(|source| Error::Receiver {
                receiver: "exporter",
                address: listen.to_owned(),
                source,
            })?;
        log::info!("exporter serving http://{listen}/metrics");
        let latest = Latest::default();
        let app = Router::new()
            .route("/metrics", get(scrape))
            .with_state((Arc::clone(&latest), expire));
        let listen = listen.to_owned();
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await
            {
                log::error!("exporter on {listen}: {err}");
            }
        });
        Ok(Self { latest })
    }
}

impl Sink for Exporter {
    /// Only updates the map, so there's nothing to await.
    fn send(&mut self, batch: &[Arc<Metric>]) -> impl Future<Output = io::Result<()>> + Send {
        let now = Instant::now();
        self.latest
            .lock()
            .expect("exporter lock is never held across a panic")
            .extend(batch.iter().map(|m| (m.series(), (Arc::clone(m), now))));
        std::future::ready(Ok(()))
    }
}

/// OpenMetrics if the scraper asks for it, else Prometheus text. Expired series
/// are dropped first. No timestamps: Prometheus stamps samples at scrape time.
async fn scrape(
    State((latest, expire)): State<(Latest, Duration)>,
    headers: HeaderMap,
) -> ([(header::HeaderName, &'static str); 1], String) {
    let format = if headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("application/openmetrics-text"))
    {
        Format::OpenMetrics
    } else {
        Format::Prometheus
    };
    let current: Vec<Arc<Metric>> = {
        let mut latest = latest
            .lock()
            .expect("exporter lock is never held across a panic");
        latest.retain(|_, (_, seen)| seen.elapsed() < expire);
        latest.values().map(|(m, _)| Arc::clone(m)).collect()
    };
    (
        [(header::CONTENT_TYPE, format.content_type())],
        exposition(current.iter().map(AsRef::as_ref), format, false),
    )
}

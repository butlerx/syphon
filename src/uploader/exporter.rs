//! Serve the latest value of each series on `/metrics` for Prometheus to scrape.

use std::{
    collections::HashSet,
    hash::{Hash, Hasher},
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
    format::openmetrics::{Format, Timestamps, exposition},
    metric::Metric,
};

type Latest = Arc<Mutex<Series>>;

/// The latest sample of each series, and when they were last pruned.
#[derive(Default)]
struct Series {
    latest: HashSet<Sample>,
    pruned: Option<Instant>,
}

impl Series {
    /// Drop series not updated within `expire`.
    fn prune(&mut self, expire: Duration, now: Instant) {
        self.latest
            .retain(|sample| now.saturating_duration_since(sample.seen) < expire);
        self.pruned = Some(now);
    }
}

/// One series' latest sample. Two are the same series when their path and tags
/// match, so the set holds one per series.
struct Sample {
    metric: Arc<Metric>,
    seen: Instant,
}

impl PartialEq for Sample {
    fn eq(&self, other: &Self) -> bool {
        self.metric.path == other.metric.path && self.metric.tags == other.metric.tags
    }
}

impl Eq for Sample {}

impl Hash for Sample {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.metric.path.hash(state);
        self.metric.tags.hash(state);
    }
}

pub(crate) struct Exporter {
    latest: Latest,
    expire: Duration,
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
        tracing::info!(%listen, "exporter serving /metrics");
        let latest = Latest::default();
        let app = Router::new()
            .route("/metrics", get(scrape))
            .with_state((Arc::clone(&latest), expire));
        let listen = listen.to_owned();
        tokio::spawn(async move {
            if let Err(err) = crate::http::serve(listener, app, shutdown).await {
                tracing::error!(%listen, error = %err, "exporter stopped");
            }
        });
        Ok(Self { latest, expire })
    }
}

impl Sink for Exporter {
    /// Only updates the set, so there's nothing to await. Expired series are
    /// pruned here too, at most once per `expire`, so the set stays bounded
    /// even when nothing scrapes.
    fn send(&mut self, batch: &[Arc<Metric>]) -> impl Future<Output = io::Result<()>> + Send {
        let now = Instant::now();
        let mut series = self
            .latest
            .lock()
            .expect("exporter lock is never held across a panic");
        for metric in batch {
            series.latest.replace(Sample {
                metric: Arc::clone(metric),
                seen: now,
            });
        }
        if series
            .pruned
            .is_none_or(|pruned| now.saturating_duration_since(pruned) >= self.expire)
        {
            series.prune(self.expire, now);
        }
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
        let mut series = latest
            .lock()
            .expect("exporter lock is never held across a panic");
        series.prune(expire, Instant::now());
        series
            .latest
            .iter()
            .map(|sample| Arc::clone(&sample.metric))
            .collect()
    };
    (
        [(header::CONTENT_TYPE, format.content_type())],
        exposition(current.iter().map(AsRef::as_ref), format, Timestamps::Omit),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metric(path: &str, value: f64) -> Arc<Metric> {
        Arc::new(Metric {
            path: path.into(),
            value,
            ..Metric::default()
        })
    }

    #[test]
    fn keeps_the_latest_per_series_and_prunes_without_a_scrape() {
        let mut exporter = Exporter {
            latest: Latest::default(),
            expire: Duration::ZERO,
        };
        drop(exporter.send(&[metric("a", 1.0), metric("a", 2.0)]));
        {
            let series = exporter.latest.lock().expect("lock");
            // A zero expiry prunes on every send, after the batch is taken.
            assert!(series.latest.is_empty());
        }
        exporter.expire = Duration::from_secs(60);
        drop(exporter.send(&[metric("a", 1.0), metric("a", 2.0), metric("b", 3.0)]));
        let series = exporter.latest.lock().expect("lock");
        let mut values: Vec<_> = series
            .latest
            .iter()
            .map(|s| (s.metric.path.clone(), s.metric.value))
            .collect();
        values.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(values, [("a".to_owned(), 2.0), ("b".to_owned(), 3.0)]);
    }
}

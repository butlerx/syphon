//! Uploaders subscribe to the receivers' broadcast, filter by pattern and send
//! batches on to their destination.
//!
//! Each destination is a [`Sink`]. It runs as a tower service behind a timeout
//! and a retry layer, so every uploader gets the same failure handling.

mod exporter;
mod file;
mod grpc;
mod otlp;
mod push;
mod statsd;
mod tcp;
mod udp;

use std::{
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use regex::Regex;
use tokio::{
    sync::{
        Mutex,
        broadcast::{self, error::TryRecvError},
    },
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;
use tower::{BoxError, Service, ServiceBuilder, ServiceExt, retry::Policy, util::BoxService};

use crate::{
    Error,
    config::{NetUploader, Uploaders},
    metric::Metric,
    stats::{Counter, Stats},
};

/// Most metrics sent in one batch.
const MAX_BATCH: usize = 1024;

/// How long a network client waits to connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long one attempt at sending a batch may take, connecting included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Further attempts after a send fails, before the batch is dropped.
const RETRIES: u32 = 2;

/// The wait before the first retry. It doubles for each retry after.
const BACKOFF: Duration = Duration::from_millis(200);

/// One batch, shared so a retry can send it again without copying.
pub(crate) type Batch = Arc<[Arc<Metric>]>;

/// A destination for metrics.
pub(crate) trait Sink: Send + 'static {
    /// Send a batch. A failure is retried, then logged and counted.
    fn send(
        &mut self,
        batch: &[Arc<Metric>],
    ) -> impl Future<Output = Result<(), std::io::Error>> + Send;
}

/// A sink as a tower service. Calls take turns on the sink, which holds a
/// connection between batches. A call the timeout cancels drops its connection,
/// and the next call opens a new one.
struct SinkService<S>(Arc<Mutex<S>>);

impl<S> Clone for SinkService<S> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<S: Sink> Service<Batch> for SinkService<S> {
    type Response = ();
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<(), std::io::Error>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, batch: Batch) -> Self::Future {
        let sink = Arc::clone(&self.0);
        Box::pin(async move { sink.lock().await.send(&batch).await })
    }
}

/// Retry a failed batch `RETRIES` times with exponential backoff. tower clones
/// the policy for each batch, so every batch gets the full count.
#[derive(Clone)]
struct Retries {
    name: Arc<str>,
    left: u32,
    backoff: Duration,
    counter: Counter,
}

impl<E: std::fmt::Display> Policy<Batch, (), E> for Retries {
    type Future = tokio::time::Sleep;

    fn retry(&mut self, _: &mut Batch, result: &mut Result<(), E>) -> Option<Self::Future> {
        let Err(err) = result else { return None };
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        let wait = self.backoff;
        self.backoff *= 2;
        self.counter.inc();
        tracing::debug!(uploader = %self.name, error = %err, ?wait, "send failed, retrying");
        Some(tokio::time::sleep(wait))
    }

    fn clone_request(&mut self, batch: &Batch) -> Option<Batch> {
        Some(Arc::clone(batch))
    }
}

/// `sink` behind a timeout per attempt and retries around those.
fn stack<S: Sink>(name: &Arc<str>, sink: S, retries: Counter) -> BoxService<Batch, (), BoxError> {
    let policy = Retries {
        name: Arc::clone(name),
        left: RETRIES,
        backoff: BACKOFF,
        counter: retries,
    };
    ServiceBuilder::new()
        .boxed()
        .retry(policy)
        .timeout(REQUEST_TIMEOUT)
        .service(SinkService(Arc::new(Mutex::new(sink))))
}

/// A sink plus its filter and counters, ready to run.
pub(crate) struct Uploader {
    name: Arc<str>,
    service: BoxService<Batch, (), BoxError>,
    filter: Regex,
    sent: Counter,
    dropped: Counter,
    errors: Counter,
}

impl Uploader {
    pub(crate) fn new(
        stats: &Stats,
        name: String,
        sink: impl Sink,
        pattern: &str,
    ) -> Result<Self, Error> {
        let filter = Regex::new(pattern).map_err(|source| Error::Pattern {
            pattern: pattern.to_owned(),
            source: Box::new(source),
        })?;
        let name: Arc<str> = name.into();
        Ok(Self {
            service: stack(
                &name,
                sink,
                stats.counter(format!("uploader.{name}.retries")),
            ),
            sent: stats.counter(format!("uploader.{name}.sent")),
            dropped: stats.counter(format!("uploader.{name}.dropped")),
            errors: stats.counter(format!("uploader.{name}.errors")),
            name,
            filter,
        })
    }

    /// Subscribe to `sender` and start in `tasks`.
    pub(crate) fn spawn(self, sender: &broadcast::Sender<Arc<Metric>>, tasks: &mut JoinSet<()>) {
        tasks.spawn(self.run(sender.subscribe()));
    }

    /// Send everything until the channel closes. Waits for one metric, then takes
    /// whatever else is already queued, so busy periods go out in large batches.
    async fn run(mut self, mut rx: broadcast::Receiver<Arc<Metric>>) {
        tracing::info!(uploader = %self.name, "uploader started");
        let mut batch = Vec::with_capacity(MAX_BATCH);
        loop {
            let closed = match rx.recv().await {
                Ok(metric) => {
                    self.keep(&mut batch, metric);
                    self.fill(&mut rx, &mut batch)
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    self.lagged(n);
                    false
                }
                Err(broadcast::error::RecvError::Closed) => true,
            };
            if !batch.is_empty() {
                self.send(batch.drain(..).collect()).await;
            }
            if closed {
                tracing::info!(uploader = %self.name, "uploader stopped");
                return;
            }
        }
    }

    async fn send(&mut self, batch: Batch) {
        let len = batch.len();
        let result = match self.service.ready().await {
            Ok(service) => service.call(batch).await,
            Err(err) => Err(err),
        };
        match result {
            Ok(()) => self.sent.add(len as u64),
            Err(err) => {
                self.errors.inc();
                tracing::warn!(
                    uploader = %self.name,
                    dropped = len,
                    error = %err,
                    "send failed, batch dropped"
                );
            }
        }
    }

    /// Take queued metrics until the batch is full or the queue is empty.
    /// Returns whether the channel has closed.
    fn fill(
        &self,
        rx: &mut broadcast::Receiver<Arc<Metric>>,
        batch: &mut Vec<Arc<Metric>>,
    ) -> bool {
        while batch.len() < MAX_BATCH {
            match rx.try_recv() {
                Ok(metric) => self.keep(batch, metric),
                Err(TryRecvError::Lagged(n)) => self.lagged(n),
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Closed) => return true,
            }
        }
        false
    }

    fn keep(&self, batch: &mut Vec<Arc<Metric>>, metric: Arc<Metric>) {
        if self.filter.is_match(&metric.path) {
            batch.push(metric);
        }
    }

    /// This uploader fell behind and the channel overwrote `n` metrics.
    fn lagged(&self, n: u64) {
        self.dropped.add(n);
        tracing::warn!(uploader = %self.name, dropped = n, "uploader fell behind");
    }
}

/// Build every enabled uploader. Fails on the first invalid pattern or address,
/// or an exporter that can't bind its port.
pub(crate) async fn build(
    config: &Uploaders,
    stats: &Stats,
    shutdown: &CancellationToken,
) -> Result<Vec<Uploader>, Error> {
    let enabled = |list: &'static str, cfgs: &[NetUploader]| {
        cfgs.iter()
            .enumerate()
            .filter(|(_, cfg)| cfg.enabled)
            .map(move |(i, cfg)| {
                (
                    format!("{list}.{i}"),
                    format!("{}:{}", cfg.host, cfg.port),
                    cfg.pattern.clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let tcp = enabled("tcp", &config.tcp)
        .into_iter()
        .map(|(name, addr, pattern)| Uploader::new(stats, name, tcp::Tcp::new(addr), &pattern));
    let udp = enabled("udp", &config.udp)
        .into_iter()
        .map(|(name, addr, pattern)| Uploader::new(stats, name, udp::Udp::new(addr), &pattern));
    let grpc = enabled("grpc", &config.grpc)
        .into_iter()
        .map(|(name, addr, pattern)| {
            grpc::Grpc::new(&addr).and_then(|sink| Uploader::new(stats, name, sink, &pattern))
        });
    let file = config
        .file
        .iter()
        .enumerate()
        .filter(|(_, cfg)| cfg.enabled)
        .map(|(i, cfg)| {
            Uploader::new(
                stats,
                format!("file.{i}"),
                file::File::new(cfg.path.clone()),
                &cfg.pattern,
            )
        });
    let otlp = config
        .otlp
        .iter()
        .enumerate()
        .filter(|(_, cfg)| cfg.enabled)
        .map(|(i, cfg)| {
            otlp::Otlp::new(&cfg.endpoint)
                .and_then(|sink| Uploader::new(stats, format!("otlp.{i}"), sink, &cfg.pattern))
        });
    let push = config
        .openmetrics
        .iter()
        .enumerate()
        .filter(|(_, cfg)| cfg.enabled)
        .map(|(i, cfg)| {
            let sink = push::Push::new(cfg.url.clone(), cfg.format, cfg.timestamps.into());
            Uploader::new(stats, format!("openmetrics.{i}"), sink, &cfg.pattern)
        });
    let statsd = enabled("statsd", &config.statsd)
        .into_iter()
        .map(|(name, addr, pattern)| {
            statsd::Statsd::new(&addr).and_then(|sink| Uploader::new(stats, name, sink, &pattern))
        });
    let mut built: Vec<Uploader> = tcp
        .chain(udp)
        .chain(grpc)
        .chain(file)
        .chain(otlp)
        .chain(push)
        .chain(statsd)
        .collect::<Result<_, _>>()?;
    for (i, cfg) in config
        .exporter
        .iter()
        .enumerate()
        .filter(|(_, cfg)| cfg.enabled)
    {
        let sink = exporter::Exporter::bind(&cfg.listen, cfg.expire, shutdown.clone()).await?;
        built.push(Uploader::new(
            stats,
            format!("exporter.{i}"),
            sink,
            &cfg.pattern,
        )?);
    }
    Ok(built)
}

/// The uploader for the internal metrics endpoint: `tcp://host:port` or
/// `udp://host:port`. `local` or empty means none: they go through the pipeline.
pub(crate) fn endpoint(endpoint: &str, stats: &Stats) -> Result<Option<Uploader>, Error> {
    const NAME: &str = "metric_endpoint";
    match endpoint.split_once("://") {
        None if endpoint.is_empty() || endpoint == "local" => Ok(None),
        Some(("tcp", addr)) if !addr.is_empty() => {
            Uploader::new(stats, NAME.into(), tcp::Tcp::new(addr.into()), ".*").map(Some)
        }
        Some(("udp", addr)) if !addr.is_empty() => {
            Uploader::new(stats, NAME.into(), udp::Udp::new(addr.into()), ".*").map(Some)
        }
        _ => Err(Error::MetricEndpoint(endpoint.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        io,
        sync::atomic::{AtomicU32, Ordering},
    };

    use super::*;

    /// Fails its first `failures` sends, or hangs on every send if `hang` is set.
    struct Flaky {
        calls: Arc<AtomicU32>,
        failures: u32,
        hang: bool,
    }

    impl Sink for Flaky {
        async fn send(&mut self, _: &[Arc<Metric>]) -> io::Result<()> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            if self.hang {
                std::future::pending::<()>().await;
            }
            if call < self.failures {
                return Err(io::Error::other("down"));
            }
            Ok(())
        }
    }

    fn batch() -> Batch {
        Arc::from([Arc::new(Metric {
            path: "a.b".into(),
            tags: BTreeMap::new(),
            value: 1.0,
            timestamp: 1,
        })])
    }

    async fn send(failures: u32, hang: bool) -> (Result<(), BoxError>, u32, u64) {
        let calls = Arc::new(AtomicU32::new(0));
        let stats = Stats::default();
        let retries = stats.counter("retries");
        let sink = Flaky {
            calls: Arc::clone(&calls),
            failures,
            hang,
        };
        let service = stack(&Arc::from("test"), sink, retries.clone());
        let result = service.oneshot(batch()).await;
        (result, calls.load(Ordering::SeqCst), retries.take())
    }

    #[tokio::test(start_paused = true)]
    async fn retries_until_the_sink_recovers() {
        let (result, calls, retries) = send(RETRIES, false).await;
        assert!(result.is_ok());
        assert_eq!(calls, RETRIES + 1);
        assert_eq!(retries, u64::from(RETRIES));
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_after_the_last_retry() {
        let (result, calls, _) = send(u32::MAX, false).await;
        assert_eq!(result.unwrap_err().to_string(), "down");
        assert_eq!(calls, RETRIES + 1);
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_each_attempt() {
        let (result, calls, _) = send(0, true).await;
        assert!(result.unwrap_err().is::<tower::timeout::error::Elapsed>());
        assert_eq!(calls, RETRIES + 1);
    }
}

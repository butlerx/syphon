//! Uploaders subscribe to the receivers' broadcast, filter by pattern and send
//! batches on to their destination.

mod exporter;
mod file;
mod grpc;
mod otlp;
mod push;
mod statsd;
mod tcp;
mod udp;

use std::{sync::Arc, time::Duration};

use regex::Regex;
use tokio::{
    sync::broadcast::{self, error::TryRecvError},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use crate::{
    Error,
    config::{NetUploader, Uploaders},
    metric::Metric,
    stats::{Counter, Stats},
};

/// Most metrics sent in one batch.
const MAX_BATCH: usize = 1024;

/// How long a network uploader waits to connect before failing the batch.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a network uploader waits for one batch to be sent and answered.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// A destination for metrics.
pub(crate) trait Sink: Send + 'static {
    /// Send a batch. Errors are logged and counted; the batch is dropped.
    fn send(
        &mut self,
        batch: &[Arc<Metric>],
    ) -> impl Future<Output = Result<(), std::io::Error>> + Send;
}

/// A sink plus its filter and counters, ready to run.
pub(crate) struct Uploader<S> {
    name: String,
    sink: S,
    filter: Regex,
    sent: Counter,
    dropped: Counter,
    errors: Counter,
}

impl<S: Sink> Uploader<S> {
    pub(crate) fn new(stats: &Stats, name: String, sink: S, pattern: &str) -> Result<Self, Error> {
        let filter = Regex::new(pattern).map_err(|source| Error::Pattern {
            pattern: pattern.to_owned(),
            source: Box::new(source),
        })?;
        Ok(Self {
            sent: stats.counter(format!("uploader.{name}.sent")),
            dropped: stats.counter(format!("uploader.{name}.dropped")),
            errors: stats.counter(format!("uploader.{name}.errors")),
            name,
            sink,
            filter,
        })
    }

    /// Send everything until the channel closes. Waits for one metric, then takes
    /// whatever else is already queued, so busy periods go out in large batches.
    pub(crate) async fn run(mut self, mut rx: broadcast::Receiver<Arc<Metric>>) {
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
                match self.sink.send(&batch).await {
                    Ok(()) => self.sent.add(batch.len() as u64),
                    Err(err) => {
                        self.errors.inc();
                        tracing::warn!(
                            uploader = %self.name,
                            dropped = batch.len(),
                            error = %err,
                            "send failed, batch dropped"
                        );
                    }
                }
                batch.clear();
            }
            if closed {
                tracing::info!(uploader = %self.name, "uploader stopped");
                return;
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

/// Any uploader, built and validated but not yet subscribed.
pub(crate) enum Built {
    Tcp(Uploader<tcp::Tcp>),
    Udp(Uploader<udp::Udp>),
    Grpc(Uploader<grpc::Grpc>),
    File(Uploader<file::File>),
    Otlp(Uploader<otlp::Otlp>),
    Push(Uploader<push::Push>),
    Exporter(Uploader<exporter::Exporter>),
    Statsd(Uploader<statsd::Statsd>),
}

impl Built {
    /// Subscribe to `sender` and start in `tasks`.
    pub(crate) fn spawn(self, sender: &broadcast::Sender<Arc<Metric>>, tasks: &mut JoinSet<()>) {
        let rx = sender.subscribe();
        match self {
            Self::Tcp(u) => tasks.spawn(u.run(rx)),
            Self::Udp(u) => tasks.spawn(u.run(rx)),
            Self::Grpc(u) => tasks.spawn(u.run(rx)),
            Self::File(u) => tasks.spawn(u.run(rx)),
            Self::Otlp(u) => tasks.spawn(u.run(rx)),
            Self::Push(u) => tasks.spawn(u.run(rx)),
            Self::Exporter(u) => tasks.spawn(u.run(rx)),
            Self::Statsd(u) => tasks.spawn(u.run(rx)),
        };
    }
}

/// Build every enabled uploader. Fails on the first invalid pattern or address,
/// or an exporter that can't bind its port.
pub(crate) async fn build(
    config: &Uploaders,
    stats: &Stats,
    shutdown: &CancellationToken,
) -> Result<Vec<Built>, Error> {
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
        .map(|(name, addr, pattern)| {
            Uploader::new(stats, name, tcp::Tcp::new(addr), &pattern).map(Built::Tcp)
        });
    let udp = enabled("udp", &config.udp)
        .into_iter()
        .map(|(name, addr, pattern)| {
            Uploader::new(stats, name, udp::Udp::new(addr), &pattern).map(Built::Udp)
        });
    let grpc = enabled("grpc", &config.grpc)
        .into_iter()
        .map(|(name, addr, pattern)| {
            grpc::Grpc::new(&addr)
                .and_then(|sink| Uploader::new(stats, name, sink, &pattern))
                .map(Built::Grpc)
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
            .map(Built::File)
        });
    let otlp = config
        .otlp
        .iter()
        .enumerate()
        .filter(|(_, cfg)| cfg.enabled)
        .map(|(i, cfg)| {
            otlp::Otlp::new(&cfg.endpoint)
                .and_then(|sink| Uploader::new(stats, format!("otlp.{i}"), sink, &cfg.pattern))
                .map(Built::Otlp)
        });
    let push = config
        .openmetrics
        .iter()
        .enumerate()
        .filter(|(_, cfg)| cfg.enabled)
        .map(|(i, cfg)| {
            let sink = push::Push::new(cfg.url.clone(), cfg.format, cfg.timestamps.into());
            Uploader::new(stats, format!("openmetrics.{i}"), sink, &cfg.pattern).map(Built::Push)
        });
    let statsd = enabled("statsd", &config.statsd)
        .into_iter()
        .map(|(name, addr, pattern)| {
            statsd::Statsd::new(&addr)
                .and_then(|sink| Uploader::new(stats, name, sink, &pattern))
                .map(Built::Statsd)
        });
    let mut built: Vec<Built> = tcp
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
        built.push(Built::Exporter(Uploader::new(
            stats,
            format!("exporter.{i}"),
            sink,
            &cfg.pattern,
        )?));
    }
    Ok(built)
}

/// The uploader for the internal metrics endpoint: `tcp://host:port` or
/// `udp://host:port`. `local` or empty means none: they go through the pipeline.
pub(crate) fn endpoint(endpoint: &str, stats: &Stats) -> Result<Option<Built>, Error> {
    const NAME: &str = "metric_endpoint";
    match endpoint.split_once("://") {
        None if endpoint.is_empty() || endpoint == "local" => Ok(None),
        Some(("tcp", addr)) if !addr.is_empty() => {
            Uploader::new(stats, NAME.into(), tcp::Tcp::new(addr.into()), ".*")
                .map(|u| Some(Built::Tcp(u)))
        }
        Some(("udp", addr)) if !addr.is_empty() => {
            Uploader::new(stats, NAME.into(), udp::Udp::new(addr.into()), ".*")
                .map(|u| Some(Built::Udp(u)))
        }
        _ => Err(Error::MetricEndpoint(endpoint.to_owned())),
    }
}

/// Graphite plaintext for a batch: one line per metric.
fn graphite(batch: &[Arc<Metric>]) -> String {
    batch.iter().map(ToString::to_string).collect()
}

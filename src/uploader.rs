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
    collections::VecDeque,
    num::NonZeroUsize,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, Instant},
};

use num_traits::ToPrimitive;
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
    channel::{self, Channel, Chunk, Load},
    config::{NetUploader, Uploaders},
    metric::Metric,
    telemetry::{self, Telemetry},
};

/// Most metrics sent in one batch.
const MAX_BATCH: usize = channel::CHUNK;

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
/// the policy for each batch, so every batch gets the full count. A failure
/// marks the uploader unhealthy at once, so receivers stop waiting on it.
#[derive(Clone)]
struct Retries {
    name: Arc<str>,
    left: u32,
    backoff: Duration,
    counter: metrics::Counter,
    load: Arc<Load>,
}

impl<E: std::fmt::Display> Policy<Batch, (), E> for Retries {
    type Future = tokio::time::Sleep;

    fn retry(&mut self, _: &mut Batch, result: &mut Result<(), E>) -> Option<Self::Future> {
        let Err(err) = result else { return None };
        self.load.set_healthy(false);
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        let wait = self.backoff;
        self.backoff *= 2;
        self.counter.increment(1);
        tracing::debug!(uploader = %self.name, error = %err, ?wait, "send failed, retrying");
        Some(tokio::time::sleep(wait))
    }

    fn clone_request(&mut self, batch: &Batch) -> Option<Batch> {
        Some(Arc::clone(batch))
    }
}

/// `sink` behind a timeout per attempt and retries around those.
fn stack<S: Sink>(
    name: &Arc<str>,
    sink: S,
    retries: metrics::Counter,
    load: &Arc<Load>,
) -> BoxService<Batch, (), BoxError> {
    let policy = Retries {
        name: Arc::clone(name),
        left: RETRIES,
        backoff: BACKOFF,
        counter: retries,
        load: Arc::clone(load),
    };
    ServiceBuilder::new()
        .boxed()
        .retry(policy)
        .timeout(REQUEST_TIMEOUT)
        .service(SinkService(Arc::new(Mutex::new(sink))))
}

/// A sink plus its filter, queue and metrics, ready to run.
pub(crate) struct Uploader {
    name: Arc<str>,
    service: BoxService<Batch, (), BoxError>,
    /// `None` when the pattern matches everything.
    filter: Option<Regex>,
    /// Most metrics queued while a send is in flight.
    buffer: usize,
    /// What the receivers see of this uploader's queue and health.
    load: Arc<Load>,
    /// The number of the next metric expected from the channel.
    next: u64,
    /// The queue has been full since the last batch started; warned once.
    overflowing: bool,
    meters: Meters,
}

/// An uploader's own metrics: see [`crate::telemetry`].
struct Meters {
    exported: metrics::Counter,
    timed_out: metrics::Counter,
    failed: metrics::Counter,
    lagged: metrics::Counter,
    overflowed: metrics::Counter,
    queue_size: metrics::Gauge,
    queue_capacity: metrics::Gauge,
    duration: metrics::Histogram,
}

impl Meters {
    fn new(telemetry: &Telemetry, kind: &'static str, name: &str) -> Self {
        let component = [("otel.component.type", kind), ("otel.component.name", name)];
        let with_error = |error| {
            let [kind, name] = component;
            [kind, name, ("error.type", error)]
        };
        Self {
            exported: telemetry.counter(telemetry::EXPORTED, &component),
            timed_out: telemetry.counter(telemetry::EXPORTED, &with_error("timeout")),
            failed: telemetry.counter(telemetry::EXPORTED, &with_error("send")),
            lagged: telemetry.counter(telemetry::DROPPED, &with_error("lagged")),
            overflowed: telemetry.counter(telemetry::DROPPED, &with_error("queue_full")),
            queue_size: telemetry.gauge(telemetry::QUEUE_SIZE, &component),
            queue_capacity: telemetry.gauge(telemetry::QUEUE_CAPACITY, &component),
            duration: telemetry.histogram(telemetry::SEND_DURATION, &component),
        }
    }
}

/// A send in flight: how many metrics it carries, when it started, and the send.
type Sending = (
    usize,
    Instant,
    <BoxService<Batch, (), BoxError> as Service<Batch>>::Future,
);

impl Uploader {
    /// An uploader of type `kind` (`tcp`, `otlp`, ...) named `name` (`tcp.0`).
    pub(crate) fn new(
        telemetry: &Telemetry,
        kind: &'static str,
        name: String,
        sink: impl Sink,
        pattern: &str,
    ) -> Result<Self, Error> {
        let filter = Regex::new(pattern).map_err(|source| Error::Pattern {
            pattern: pattern.to_owned(),
            source: Box::new(source),
        })?;
        let filter = (!matches!(pattern, "" | ".*")).then_some(filter);
        let retries = telemetry.counter(
            telemetry::RETRIES,
            &[
                ("otel.component.type", kind),
                ("otel.component.name", &name),
            ],
        );
        let meters = Meters::new(telemetry, kind, &name);
        let name: Arc<str> = name.into();
        let buffer = Uploaders::default().buffer;
        let load = Arc::new(Load::new(buffer.get()));
        Ok(Self {
            service: stack(&name, sink, retries, &load),
            overflowing: false,
            meters,
            name,
            filter,
            buffer: 0,
            load,
            next: 0,
        }
        .with_buffer(buffer))
    }

    fn with_buffer(mut self, buffer: NonZeroUsize) -> Self {
        self.buffer = buffer.get();
        self.load.set_buffer(self.buffer);
        self.meters.queue_capacity.set(gauge_value(self.buffer));
        self
    }

    /// Send everything until the channel closes and the queue is empty.
    ///
    /// Reading the channel never waits on a send: while one batch is in flight,
    /// retries included, new metrics queue here, up to `buffer`. The next batch
    /// takes everything queued, up to `MAX_BATCH`, so a slow destination gets
    /// larger batches rather than falling behind.
    async fn run(mut self, mut rx: channel::Receiver) {
        tracing::info!(uploader = %self.name, "uploader started");
        // However this task ends, panics included, receivers stop waiting on it.
        let _closed = Closed(Arc::clone(&self.load));
        let mut queue = VecDeque::new();
        let mut sending: Option<Sending> = None;
        let mut closed = false;
        loop {
            if sending.is_none() && !queue.is_empty() {
                let batch: Batch = queue.drain(..queue.len().min(MAX_BATCH)).collect();
                self.overflowing = false;
                sending = Some(self.start(batch).await);
            }
            self.meters.queue_size.set(gauge_value(queue.len()));
            self.load.set_progress(self.next, queue.len());
            if closed && sending.is_none() {
                tracing::info!(uploader = %self.name, "uploader stopped");
                return;
            }
            tokio::select! {
                received = rx.recv(), if !closed => match received {
                    Ok(chunk) => {
                        self.receive(&mut queue, &chunk);
                        closed = self.fill(&mut rx, &mut queue);
                    }
                    // The next chunk's number says how many metrics were missed.
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => closed = true,
                },
                result = async { sending.as_mut().expect("guarded").2.as_mut().await },
                    if sending.is_some() =>
                {
                    let (len, started, _) = sending.take().expect("guarded");
                    self.meters.duration.record(started.elapsed());
                    self.finish(len, &result);
                }
            }
        }
    }

    /// Start sending `batch`.
    async fn start(&mut self, batch: Batch) -> Sending {
        let len = batch.len();
        let started = Instant::now();
        self.load.set_sending(true);
        let future = match self.service.ready().await {
            Ok(service) => service.call(batch),
            Err(err) => Box::pin(std::future::ready(Err(err))),
        };
        (len, started, future)
    }

    fn finish(&self, len: usize, result: &Result<(), BoxError>) {
        let len = len as u64;
        self.load.set_sending(false);
        self.load.set_healthy(result.is_ok());
        match result {
            Ok(()) => self.meters.exported.increment(len),
            Err(err) => {
                if err.is::<tower::timeout::error::Elapsed>() {
                    self.meters.timed_out.increment(len);
                } else {
                    self.meters.failed.increment(len);
                }
                tracing::warn!(
                    uploader = %self.name,
                    dropped = len,
                    error = %err,
                    "send failed, batch dropped"
                );
            }
        }
    }

    /// Take metrics already in the channel, without waiting.
    /// Returns whether the channel has closed.
    fn fill(&mut self, rx: &mut channel::Receiver, queue: &mut VecDeque<Arc<Metric>>) -> bool {
        loop {
            match rx.try_recv() {
                Ok(chunk) => self.receive(queue, &chunk),
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Closed) => return true,
            }
        }
    }

    /// Queue a chunk's matching metrics, counting any the channel overwrote
    /// before this uploader read them.
    fn receive(&mut self, queue: &mut VecDeque<Arc<Metric>>, chunk: &Chunk) {
        if chunk.first > self.next {
            self.lagged(chunk.first - self.next);
        }
        self.next = chunk.first + chunk.metrics.len() as u64;
        for metric in &chunk.metrics {
            self.enqueue(queue, metric);
        }
    }

    /// Queue `metric` if it matches the pattern. A full queue drops its oldest.
    fn enqueue(&mut self, queue: &mut VecDeque<Arc<Metric>>, metric: &Arc<Metric>) {
        if self
            .filter
            .as_ref()
            .is_some_and(|filter| !filter.is_match(&metric.path))
        {
            return;
        }
        if queue.len() == self.buffer {
            queue.pop_front();
            self.meters.overflowed.increment(1);
            if !self.overflowing {
                self.overflowing = true;
                tracing::warn!(
                    uploader = %self.name,
                    buffer = self.buffer,
                    "buffer full, dropping the oldest metrics"
                );
            }
        }
        queue.push_back(Arc::clone(metric));
    }

    /// This uploader fell behind and the channel overwrote `n` metrics.
    fn lagged(&self, n: u64) {
        self.meters.lagged.increment(n);
        tracing::warn!(uploader = %self.name, dropped = n, "uploader fell behind");
    }
}

/// Marks an uploader's load closed when its task ends.
struct Closed(Arc<Load>);

impl Drop for Closed {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Start `uploaders` in `tasks`, and return the channel that feeds them.
pub(crate) fn spawn(uploaders: Vec<Uploader>, tasks: &mut JoinSet<()>) -> Channel {
    let channel = Channel::new(uploaders.iter().map(|u| Arc::clone(&u.load)));
    for uploader in uploaders {
        tasks.spawn(uploader.run(channel.subscribe()));
    }
    channel
}

/// A count as a gauge value. Counts past 2^53 lose precision, which a queue
/// length never reaches.
fn gauge_value(count: usize) -> f64 {
    count.to_f64().unwrap_or(f64::MAX)
}

/// Build every enabled uploader. Each is named `{prefix}{list}.{index}`, e.g.
/// `tcp.0`, or `metric.tcp.0` for those sending syphon's own metrics. Fails on
/// the first invalid pattern or address, or an exporter that can't bind its port.
pub(crate) async fn build(
    config: &Uploaders,
    prefix: &str,
    telemetry: &Telemetry,
    shutdown: &CancellationToken,
) -> Result<Vec<Uploader>, Error> {
    let name = |list: &str, i: usize| format!("{prefix}{list}.{i}");
    let net = |list: &'static str, cfgs: &[NetUploader]| {
        cfgs.iter()
            .enumerate()
            .filter(|(_, cfg)| cfg.enabled)
            .map(|(i, cfg)| {
                (
                    list,
                    name(list, i),
                    format!("{}:{}", cfg.host, cfg.port),
                    cfg.pattern.clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let tcp = net("tcp", &config.tcp)
        .into_iter()
        .map(|(kind, name, addr, pattern)| {
            Uploader::new(telemetry, kind, name, tcp::Tcp::new(addr), &pattern)
        });
    let udp = net("udp", &config.udp)
        .into_iter()
        .map(|(kind, name, addr, pattern)| {
            Uploader::new(telemetry, kind, name, udp::Udp::new(addr), &pattern)
        });
    let grpc = net("grpc", &config.grpc)
        .into_iter()
        .map(|(kind, name, addr, pattern)| {
            grpc::Grpc::new(&addr)
                .and_then(|sink| Uploader::new(telemetry, kind, name, sink, &pattern))
        });
    let file = config
        .file
        .iter()
        .enumerate()
        .filter(|(_, cfg)| cfg.enabled)
        .map(|(i, cfg)| {
            let sink = file::File::new(cfg.path.clone());
            Uploader::new(telemetry, "file", name("file", i), sink, &cfg.pattern)
        });
    let otlp = config
        .otlp
        .iter()
        .enumerate()
        .filter(|(_, cfg)| cfg.enabled)
        .map(|(i, cfg)| {
            otlp::Otlp::new(&cfg.endpoint).and_then(|sink| {
                Uploader::new(telemetry, "otlp", name("otlp", i), sink, &cfg.pattern)
            })
        });
    let push = config
        .openmetrics
        .iter()
        .enumerate()
        .filter(|(_, cfg)| cfg.enabled)
        .map(|(i, cfg)| {
            let sink = push::Push::new(cfg.url.clone(), cfg.format, cfg.timestamps.into());
            let name = name("openmetrics", i);
            Uploader::new(telemetry, "openmetrics", name, sink, &cfg.pattern)
        });
    let statsd = net("statsd", &config.statsd)
        .into_iter()
        .map(|(kind, name, addr, pattern)| {
            statsd::Statsd::new(&addr)
                .and_then(|sink| Uploader::new(telemetry, kind, name, sink, &pattern))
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
        let name = name("exporter", i);
        built.push(Uploader::new(
            telemetry,
            "exporter",
            name,
            sink,
            &cfg.pattern,
        )?);
    }
    Ok(built
        .into_iter()
        .map(|u| u.with_buffer(config.buffer))
        .collect())
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        io,
        sync::atomic::{AtomicU32, Ordering},
    };

    use super::*;
    use crate::telemetry::tests::value;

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
            ..Metric::default()
        })])
    }

    async fn send(failures: u32, hang: bool) -> (Result<(), BoxError>, u32, u64) {
        let calls = Arc::new(AtomicU32::new(0));
        let telemetry = Telemetry::new();
        let retries = telemetry.counter(telemetry::RETRIES, &[]);
        let sink = Flaky {
            calls: Arc::clone(&calls),
            failures,
            hang,
        };
        let load = Arc::new(Load::new(1));
        let service = stack(&Arc::from("test"), sink, retries.clone(), &load);
        let result = service.oneshot(batch()).await;
        let retries = telemetry
            .report(0)
            .into_iter()
            .find(|m| m.path == telemetry::RETRIES)
            .and_then(|m| m.value.to_u64())
            .expect("retries reported");
        (result, calls.load(Ordering::SeqCst), retries)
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

    /// Records every batch it gets. Each send waits until `open` is set.
    struct Gate {
        open: Arc<tokio::sync::Notify>,
        got: Arc<std::sync::Mutex<Vec<Vec<String>>>>,
    }

    impl Sink for Gate {
        async fn send(&mut self, batch: &[Arc<Metric>]) -> io::Result<()> {
            self.open.notified().await;
            self.open.notify_one();
            self.got
                .lock()
                .expect("test lock")
                .push(batch.iter().map(|m| m.path.clone()).collect());
            Ok(())
        }
    }

    fn numbered(i: usize) -> Metric {
        Metric {
            path: format!("m{i}"),
            tags: BTreeMap::new(),
            value: 1.0,
            timestamp: 1,
            ..Metric::default()
        }
    }

    /// Send `count` metrics through an uploader whose first send stalls until
    /// all are sent. Returns the batches the sink got and the dropped count.
    async fn stalled(count: usize, buffer: usize) -> (Vec<Vec<String>>, u64) {
        let telemetry = Telemetry::new();
        let open = Arc::new(tokio::sync::Notify::new());
        let got = Arc::default();
        let sink = Gate {
            open: Arc::clone(&open),
            got: Arc::clone(&got),
        };
        let uploader = Uploader::new(&telemetry, "test", "test.0".into(), sink, ".*")
            .expect("valid pattern")
            .with_buffer(NonZeroUsize::new(buffer).expect("not zero"));
        let mut tasks = JoinSet::new();
        let sender = spawn(vec![uploader], &mut tasks);
        for i in 0..count {
            sender.send([numbered(i)]).await;
            tokio::task::yield_now().await;
        }
        open.notify_one();
        drop(sender);
        tasks.join_all().await;
        let got = std::mem::take(&mut *got.lock().expect("test lock"));
        let dropped = value(&telemetry, telemetry::DROPPED, ("error.type", "queue_full"));
        (
            got,
            dropped.and_then(|v| v.to_u64()).expect("dropped reported"),
        )
    }

    #[tokio::test]
    async fn keeps_reading_while_a_send_is_stuck() {
        let (got, dropped) = stalled(100, 1000).await;
        assert_eq!(dropped, 0);
        assert_eq!(got.concat().len(), 100);
        assert_eq!(got[0], ["m0"]);
        assert_eq!(got.len(), 2, "the rest go out together: {got:?}");
    }

    /// The stuck send stops holding receivers back once it stalls, and then
    /// the buffer drops the oldest.
    #[tokio::test(start_paused = true)]
    async fn full_buffer_drops_the_oldest() {
        let (got, dropped) = stalled(100, 10).await;
        assert_eq!(dropped, 89);
        let expected: Vec<String> = (90..100).map(|i| format!("m{i}")).collect();
        assert_eq!(got, [vec!["m0".to_owned()], expected]);
    }

    /// Takes a while over each send, but every send succeeds.
    struct Slow(Arc<std::sync::Mutex<usize>>);

    impl Sink for Slow {
        async fn send(&mut self, batch: &[Arc<Metric>]) -> io::Result<()> {
            tokio::time::sleep(Duration::from_millis(50)).await;
            *self.0.lock().expect("test lock") += batch.len();
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_working_destination_paces_receivers_instead_of_dropping() {
        let telemetry = Telemetry::new();
        let got = Arc::default();
        let uploader = Uploader::new(
            &telemetry,
            "test",
            "test.0".into(),
            Slow(Arc::clone(&got)),
            ".*",
        )
        .expect("valid pattern")
        .with_buffer(NonZeroUsize::new(10).expect("not zero"));
        let mut tasks = JoinSet::new();
        let sender = spawn(vec![uploader], &mut tasks);
        for i in 0..200 {
            sender.send([numbered(i)]).await;
        }
        drop(sender);
        tasks.join_all().await;
        assert_eq!(*got.lock().expect("test lock"), 200);
        let dropped = value(&telemetry, telemetry::DROPPED, ("error.type", "queue_full"));
        assert_eq!(dropped.and_then(|v| v.to_u64()), Some(0));
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_each_attempt() {
        let (result, calls, _) = send(0, true).await;
        assert!(result.unwrap_err().is::<tower::timeout::error::Elapsed>());
        assert_eq!(calls, RETRIES + 1);
    }
}

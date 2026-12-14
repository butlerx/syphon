//! Receivers turn incoming traffic into metrics and broadcast them to every uploader.

mod file;
mod openmetrics;
mod otlp;
mod prometheus;
#[cfg(target_os = "linux")]
mod raw;
mod rejection;
mod statsd;
mod tcp;
mod udp;

use std::sync::Arc;

use tokio::{sync::broadcast, task::JoinSet};
use tokio_util::sync::CancellationToken;

use crate::{
    Error,
    config::{Config, UdpMode},
    metric::Metric,
    stats::{Counter, Stats},
};

/// The channel every receiver sends on and every uploader subscribes to.
pub(crate) type Sender = broadcast::Sender<Arc<Metric>>;

/// What a receiver needs to publish metrics and count them.
#[derive(Clone)]
pub(crate) struct Publisher {
    sender: Sender,
    received: Counter,
}

impl Publisher {
    fn new(sender: &Sender, stats: &Stats, receiver: &'static str) -> Self {
        Self {
            sender: sender.clone(),
            received: stats.counter(format!("receiver.{receiver}.received")),
        }
    }

    /// Broadcast metrics. With no uploader subscribed there's no one to send
    /// to, so the send error is ignored.
    fn publish(&self, metrics: impl IntoIterator<Item = Metric>) {
        metrics.into_iter().for_each(|metric| {
            self.received.inc();
            let _ = self.sender.send(Arc::new(metric));
        });
    }

    /// Parse graphite plaintext and broadcast every metric in it.
    fn publish_graphite(&self, text: &str) {
        self.publish(crate::format::graphite::parse(text, crate::metric::now()));
    }
}

/// Start every enabled receiver. Each runs until `shutdown` is cancelled or it fails.
pub(crate) fn spawn(
    config: &Config,
    sender: &Sender,
    stats: &Stats,
    shutdown: &CancellationToken,
) -> JoinSet<Result<(), Error>> {
    let mut tasks = JoinSet::new();
    if config.tcp.enabled {
        let publisher = Publisher::new(sender, stats, "tcp");
        tasks.spawn(tcp::serve(
            config.tcp.listen.clone(),
            publisher,
            shutdown.clone(),
        ));
    }
    if config.udp.enabled {
        let listen = config.udp.listen.clone();
        match config.udp.mode {
            UdpMode::Normal => {
                let publisher = Publisher::new(sender, stats, "udp");
                tasks.spawn(udp::serve(listen, publisher, shutdown.clone()));
            }
            UdpMode::Promiscuous => {
                let publisher = Publisher::new(sender, stats, "udp_promiscuous");
                tasks.spawn(promiscuous(listen, publisher, shutdown.clone()));
            }
        }
    }
    if config.prometheus.enabled {
        let publisher = Publisher::new(sender, stats, "prometheus");
        tasks.spawn(prometheus::serve(
            config.prometheus.listen.clone(),
            publisher,
            shutdown.clone(),
        ));
    }
    if config.otlp.enabled {
        if !config.otlp.grpc_listen.is_empty() {
            let publisher = Publisher::new(sender, stats, "otlp_grpc");
            tasks.spawn(otlp::serve_grpc(
                config.otlp.grpc_listen.clone(),
                publisher,
                shutdown.clone(),
            ));
        }
        if !config.otlp.http_listen.is_empty() {
            let publisher = Publisher::new(sender, stats, "otlp_http");
            tasks.spawn(otlp::serve_http(
                config.otlp.http_listen.clone(),
                publisher,
                shutdown.clone(),
            ));
        }
    }
    if config.openmetrics.enabled {
        let publisher = Publisher::new(sender, stats, "openmetrics");
        tasks.spawn(openmetrics::serve(
            config.openmetrics.listen.clone(),
            publisher,
            shutdown.clone(),
        ));
    }
    if config.statsd.enabled {
        let publisher = Publisher::new(sender, stats, "statsd");
        tasks.spawn(statsd::serve(
            config.statsd.clone(),
            publisher,
            shutdown.clone(),
        ));
    }
    if config.file.enabled {
        let publisher = Publisher::new(sender, stats, "file");
        tasks.spawn(file::read(config.file.path.clone(), publisher));
    }
    tasks
}

#[cfg(target_os = "linux")]
use raw::serve as promiscuous;

/// Raw sockets that see another process's UDP traffic are Linux-only.
#[cfg(not(target_os = "linux"))]
fn promiscuous(
    listen: String,
    _publisher: Publisher,
    _shutdown: CancellationToken,
) -> std::future::Ready<Result<(), Error>> {
    std::future::ready(Err(Error::Receiver {
        receiver: "udp (promiscuous)",
        address: listen,
        source: std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "promiscuous mode needs Linux raw sockets",
        ),
    }))
}

/// A receiver's error, with its name and address attached.
fn receiver_error(receiver: &'static str, address: &str) -> impl FnOnce(std::io::Error) -> Error {
    let address = address.to_owned();
    move |source| Error::Receiver {
        receiver,
        address,
        source,
    }
}

//! Receivers turn incoming traffic into metrics and broadcast them to every uploader.

mod file;
mod openmetrics;
mod otlp;
mod prometheus;
mod raw;
mod rejection;
mod statsd;
mod tcp;
mod udp;

use raw::Protocol;

use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::{
    Error,
    channel::Channel,
    config::{Config, ListenMode},
    metric::Metric,
    telemetry::{self, Telemetry},
};

/// What a receiver needs to publish metrics and count them.
#[derive(Clone)]
pub(crate) struct Publisher {
    channel: Channel,
    received: metrics::Counter,
}

impl Publisher {
    fn new(channel: &Channel, telemetry: &Telemetry, receiver: &'static str) -> Self {
        Self {
            channel: channel.clone(),
            received: telemetry.counter(telemetry::RECEIVED, &[("otel.component.type", receiver)]),
        }
    }

    /// Broadcast metrics, waiting while the uploaders catch up.
    async fn publish<I>(&self, metrics: I)
    where
        I: IntoIterator<Item = Metric>,
        I::IntoIter: Send,
    {
        let sent = self.channel.send(metrics).await;
        self.received.increment(sent as u64);
    }

    /// Parse graphite plaintext and broadcast every metric in it.
    async fn publish_graphite(&self, text: &str) {
        self.publish(crate::format::graphite::parse(text, crate::metric::now()))
            .await;
    }
}

/// Start every enabled receiver. Each runs until `shutdown` is cancelled or it fails.
pub(crate) fn spawn(
    config: &Config,
    sender: &Channel,
    telemetry: &Telemetry,
    shutdown: &CancellationToken,
) -> JoinSet<Result<(), Error>> {
    let mut tasks = JoinSet::new();
    if config.tcp.enabled {
        let listen = config.tcp.listen.clone();
        match config.tcp.mode {
            ListenMode::Normal => {
                let publisher = Publisher::new(sender, telemetry, "tcp");
                tasks.spawn(tcp::serve(listen, publisher, shutdown.clone()));
            }
            ListenMode::Promiscuous => {
                let publisher = Publisher::new(sender, telemetry, "tcp_promiscuous");
                tasks.spawn(raw::serve(
                    listen,
                    Protocol::Tcp,
                    publisher,
                    shutdown.clone(),
                ));
            }
        }
    }
    if config.udp.enabled {
        let listen = config.udp.listen.clone();
        match config.udp.mode {
            ListenMode::Normal => {
                let publisher = Publisher::new(sender, telemetry, "udp");
                tasks.spawn(udp::serve(listen, publisher, shutdown.clone()));
            }
            ListenMode::Promiscuous => {
                let publisher = Publisher::new(sender, telemetry, "udp_promiscuous");
                tasks.spawn(raw::serve(
                    listen,
                    Protocol::Udp,
                    publisher,
                    shutdown.clone(),
                ));
            }
        }
    }
    if config.prometheus.enabled {
        let publisher = Publisher::new(sender, telemetry, "prometheus");
        tasks.spawn(prometheus::serve(
            config.prometheus.listen.clone(),
            publisher,
            shutdown.clone(),
        ));
    }
    if config.otlp.enabled {
        if !config.otlp.grpc_listen.is_empty() {
            let publisher = Publisher::new(sender, telemetry, "otlp_grpc");
            tasks.spawn(otlp::serve_grpc(
                config.otlp.grpc_listen.clone(),
                publisher,
                shutdown.clone(),
            ));
        }
        if !config.otlp.http_listen.is_empty() {
            let publisher = Publisher::new(sender, telemetry, "otlp_http");
            tasks.spawn(otlp::serve_http(
                config.otlp.http_listen.clone(),
                publisher,
                shutdown.clone(),
            ));
        }
    }
    if config.openmetrics.enabled {
        let publisher = Publisher::new(sender, telemetry, "openmetrics");
        tasks.spawn(openmetrics::serve(
            config.openmetrics.listen.clone(),
            publisher,
            shutdown.clone(),
        ));
    }
    if config.statsd.enabled {
        let publisher = Publisher::new(sender, telemetry, "statsd");
        tasks.spawn(statsd::serve(
            config.statsd.clone(),
            publisher,
            shutdown.clone(),
        ));
    }
    if config.file.enabled {
        let publisher = Publisher::new(sender, telemetry, "file");
        tasks.spawn(file::read(config.file.path.clone(), publisher));
    }
    tasks
}

/// A receiver's error, with its name and address attached.
fn receiver_error(receiver: &'static str, address: &str) -> impl Fn(std::io::Error) -> Error {
    let address = address.to_owned();
    move |source| Error::Receiver {
        receiver,
        address: address.clone(),
        source,
    }
}

/// The kernel receive buffer asked for on UDP sockets, so a burst waits there
/// rather than being dropped. The kernel caps it (`net.core.rmem_max` on Linux).
const UDP_RECEIVE_BUFFER: usize = 8 * 1024 * 1024;

/// Bind a UDP socket with a large receive buffer.
async fn bind_udp(listen: &str) -> std::io::Result<tokio::net::UdpSocket> {
    let address = tokio::net::lookup_host(listen)
        .await?
        .next()
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "address resolved to nothing")
        })?;
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(address),
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )?;
    // Best effort: a smaller buffer still works.
    if let Err(err) = socket.set_recv_buffer_size(UDP_RECEIVE_BUFFER) {
        tracing::debug!(%listen, error = %err, "could not enlarge the receive buffer");
    }
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    tokio::net::UdpSocket::from_std(socket.into())
}

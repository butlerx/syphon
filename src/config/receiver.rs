//! The receivers' sections: where syphon listens, and for what. One module each.

mod file;
mod openmetrics;
mod otlp;
mod prometheus;
mod statsd;
mod tcp;
mod udp;

pub use file::FileReceiver;
pub use openmetrics::OpenMetricsReceiver;
pub use otlp::OtlpReceiver;
pub use prometheus::PrometheusReceiver;
pub use statsd::StatsdReceiver;
pub use tcp::TcpReceiver;
pub use udp::UdpReceiver;

use serde::{Deserialize, Serialize};

/// How the TCP and UDP receivers get their traffic.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ListenMode {
    /// Bind the port like any server.
    #[default]
    Normal,
    /// Copy packets sent to the port from a raw socket, so another process can
    /// own the port. Linux only, and needs `CAP_NET_RAW`.
    Promiscuous,
}

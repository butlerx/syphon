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
pub use udp::{UdpMode, UdpReceiver};

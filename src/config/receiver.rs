//! The receivers' sections: where syphon listens, and for what.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::duration;

/// Graphite lines read from a file once at start-up.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct FileReceiver {
    /// Off unless set.
    pub enabled: bool,
    /// File to read.
    pub path: String,
}

impl Default for FileReceiver {
    fn default() -> Self {
        Self {
            enabled: false,
            path: "metrics.txt".into(),
        }
    }
}

/// How the UDP receiver gets its packets.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UdpMode {
    /// Bind the port like any server.
    #[default]
    Normal,
    /// Copy packets sent to the port from a raw socket, so another process can
    /// own the port. Linux only, and needs `CAP_NET_RAW`.
    Promiscuous,
}

/// Graphite plaintext over UDP.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct UdpReceiver {
    /// On by default.
    pub enabled: bool,
    /// `host:port` to listen on.
    pub listen: String,
    /// `normal` or `promiscuous`.
    pub mode: UdpMode,
}

impl Default for UdpReceiver {
    fn default() -> Self {
        Self {
            enabled: true,
            listen: "127.0.0.1:2003".into(),
            mode: UdpMode::Normal,
        }
    }
}

/// Graphite plaintext over TCP.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct TcpReceiver {
    /// On by default.
    pub enabled: bool,
    /// `host:port` to listen on.
    pub listen: String,
}

impl Default for TcpReceiver {
    fn default() -> Self {
        Self {
            enabled: true,
            listen: "127.0.0.1:2003".into(),
        }
    }
}

/// Prometheus remote write over HTTP.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct PrometheusReceiver {
    /// Off unless set.
    pub enabled: bool,
    /// `host:port` to listen on. Prometheus can post to any path.
    pub listen: String,
}

impl Default for PrometheusReceiver {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: "127.0.0.1:2006".into(),
        }
    }
}

/// OpenTelemetry metrics over OTLP.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct OtlpReceiver {
    /// Off unless set.
    pub enabled: bool,
    /// `host:port` for OTLP/gRPC. Empty turns it off.
    pub grpc_listen: String,
    /// `host:port` for OTLP/HTTP (protobuf, `POST /v1/metrics`). Empty turns it off.
    pub http_listen: String,
}

impl Default for OtlpReceiver {
    fn default() -> Self {
        Self {
            enabled: false,
            grpc_listen: "127.0.0.1:4317".into(),
            http_listen: "127.0.0.1:4318".into(),
        }
    }
}

/// OpenMetrics or Prometheus text pushed over HTTP.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct OpenMetricsReceiver {
    /// Off unless set.
    pub enabled: bool,
    /// `host:port` to listen on. Clients can POST or PUT to any path.
    pub listen: String,
}

impl Default for OpenMetricsReceiver {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: "127.0.0.1:2007".into(),
        }
    }
}

/// StatsD over UDP.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct StatsdReceiver {
    /// Off unless set.
    pub enabled: bool,
    /// `host:port` to listen on.
    pub listen: String,
    /// How often aggregates are flushed, e.g. `10s`.
    #[serde(with = "duration")]
    pub interval: Duration,
    /// Percentiles reported for timers, histograms and distributions.
    pub percentiles: Vec<f64>,
}

impl Default for StatsdReceiver {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: "127.0.0.1:8125".into(),
            interval: Duration::from_secs(10),
            percentiles: vec![90.0, 95.0, 99.0],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn promiscuous_mode_parses() {
        let config: Config = toml::from_str("[udp]\nmode = \"promiscuous\"").expect("mode parses");
        assert_eq!(config.udp.mode, UdpMode::Promiscuous);
    }
}

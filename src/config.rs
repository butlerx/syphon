//! The TOML configuration. Every section is optional; missing ones take the defaults.
//!
//! Environment variables override single values from the file: `SYPHON_`, then the
//! key path with `__` between sections, e.g. `SYPHON_UDP__LISTEN=0.0.0.0:2003` or
//! `SYPHON_SHUTDOWN_TIMEOUT=10s`. Uploader lists can only be set in the file.

mod duration;
mod load;
mod receiver;
mod uploader;

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use receiver::{
    FileReceiver, OpenMetricsReceiver, OtlpReceiver, PrometheusReceiver, StatsdReceiver,
    TcpReceiver, UdpMode, UdpReceiver,
};
pub use uploader::{NetUploader, TextFormat, Uploaders};

/// Default config, printed by `syphon --print`.
pub const DEFAULT_CONFIG: &str = include_str!("../configs/config.toml");

/// The whole configuration file.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    /// After a shutdown signal, how long receivers and uploaders get to finish
    /// before syphon exits anyway. Keep it under the orchestrator's kill deadline.
    #[serde(with = "duration")]
    pub shutdown_timeout: Duration,
    /// Syphon's own throughput counters.
    pub metric: Metric,
    /// Read graphite lines from a file once at start-up.
    pub file: FileReceiver,
    /// Graphite plaintext over UDP.
    pub udp: UdpReceiver,
    /// Graphite plaintext over TCP.
    pub tcp: TcpReceiver,
    /// Prometheus remote write over HTTP.
    pub prometheus: PrometheusReceiver,
    /// OpenTelemetry metrics over OTLP gRPC and HTTP.
    pub otlp: OtlpReceiver,
    /// OpenMetrics or Prometheus text pushed over HTTP.
    pub openmetrics: OpenMetricsReceiver,
    /// StatsD (and DogStatsD) over UDP, aggregated per interval.
    pub statsd: StatsdReceiver,
    /// Where metrics are sent.
    pub uploader: Uploaders,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            shutdown_timeout: Duration::from_secs(25),
            metric: Metric::default(),
            file: FileReceiver::default(),
            udp: UdpReceiver::default(),
            tcp: TcpReceiver::default(),
            prometheus: PrometheusReceiver::default(),
            otlp: OtlpReceiver::default(),
            openmetrics: OpenMetricsReceiver::default(),
            statsd: StatsdReceiver::default(),
            uploader: Uploaders::default(),
        }
    }
}

/// Where and how often syphon reports its own counters.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Metric {
    /// `local` (or empty) feeds them through the uploaders like any other metric.
    /// `tcp://host:port` or `udp://host:port` sends them to that carbon endpoint only.
    pub endpoint: String,
    /// How often counters are reported, e.g. `1m0s` or `30s`.
    #[serde(with = "duration")]
    pub interval: Duration,
    /// Prefix for every internal metric. `{host}` is replaced with the hostname.
    pub prefix: String,
}

impl Default for Metric {
    fn default() -> Self {
        Self {
            endpoint: "local".into(),
            interval: Duration::from_secs(60),
            prefix: "syphon.{host}".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_takes_defaults() {
        let config: Config = toml::from_str("").expect("empty config parses");
        assert!(config.udp.enabled && config.tcp.enabled);
        assert!(!config.file.enabled && !config.prometheus.enabled);
        assert_eq!(config.metric.interval, Duration::from_secs(60));
        assert!(config.uploader.tcp.is_empty());
    }

    #[test]
    fn default_config_file_parses() {
        let config: Config = toml::from_str(DEFAULT_CONFIG).expect("shipped config parses");
        assert_eq!(config.uploader.file.len(), 1);
        assert_eq!(config.udp.mode, UdpMode::Normal);
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<Config>("[tcp]\nlisten_on = \"x\"").is_err());
    }
}

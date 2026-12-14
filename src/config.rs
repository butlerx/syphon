//! The TOML configuration. Every section is optional; missing ones take the defaults.
//!
//! Environment variables override single values from the file: `SYPHON_`, then the
//! key path with `__` between sections, e.g. `SYPHON_UDP__LISTEN=0.0.0.0:2003` or
//! `SYPHON_SHUTDOWN_TIMEOUT=10s`. Uploader lists can only be set in the file.

mod duration;
mod load;
mod metric;
mod receiver;
mod uploader;

use std::time::Duration;

use educe::Educe;
use serde::{Deserialize, Serialize};

pub use metric::Metric;
pub use receiver::{
    FileReceiver, ListenMode, OpenMetricsReceiver, OtlpReceiver, PrometheusReceiver,
    StatsdReceiver, TcpReceiver, UdpReceiver,
};
pub use uploader::{NetUploader, TextFormat, Uploaders};

/// Default config, printed by `syphon --print`.
pub const DEFAULT_CONFIG: &str = include_str!("../configs/config.toml");

/// The whole configuration file.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    /// After a shutdown signal, how long receivers and uploaders get to finish
    /// before syphon exits anyway. Keep it under the orchestrator's kill deadline.
    #[serde(with = "duration")]
    #[educe(Default = Duration::from_secs(25))]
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
        assert_eq!(config.udp.mode, ListenMode::Normal);
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<Config>("[tcp]\nlisten_on = \"x\"").is_err());
    }
}

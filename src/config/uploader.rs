//! The `[uploader]` section: where metrics are sent. Each protocol is a list.

use std::{num::NonZeroUsize, time::Duration};

use serde::{Deserialize, Serialize};

use super::duration;

/// Every uploader, by protocol. Each protocol can have any number.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Uploaders {
    /// Metrics each uploader holds while its destination is slow or down. When
    /// full, the oldest are dropped.
    pub buffer: NonZeroUsize,
    /// Append graphite lines to a file.
    pub file: Vec<FileUploader>,
    /// carbon-clickhouse's gRPC API.
    pub grpc: Vec<NetUploader>,
    /// Graphite plaintext over TCP.
    pub tcp: Vec<NetUploader>,
    /// Graphite plaintext over UDP.
    pub udp: Vec<NetUploader>,
    /// OpenTelemetry metrics over OTLP/gRPC.
    pub otlp: Vec<OtlpUploader>,
    /// OpenMetrics text pushed over HTTP, e.g. to a Pushgateway.
    pub openmetrics: Vec<OpenMetricsUploader>,
    /// Serve the latest value of each series on `/metrics` for Prometheus to scrape.
    pub exporter: Vec<ExporterUploader>,
    /// StatsD gauges over UDP, with DogStatsD tags.
    pub statsd: Vec<NetUploader>,
}

impl Default for Uploaders {
    fn default() -> Self {
        Self {
            buffer: NonZeroUsize::new(100_000).expect("not zero"),
            file: Vec::new(),
            grpc: Vec::new(),
            tcp: Vec::new(),
            udp: Vec::new(),
            otlp: Vec::new(),
            openmetrics: Vec::new(),
            exporter: Vec::new(),
            statsd: Vec::new(),
        }
    }
}

fn enabled() -> bool {
    true
}

fn match_all() -> String {
    ".*".into()
}

/// An uploader that sends to `host:port`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct NetUploader {
    /// On unless set to false.
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// Remote host.
    pub host: String,
    /// Remote port.
    pub port: u16,
    /// Only metrics whose path matches this regex are sent.
    #[serde(default = "match_all")]
    pub pattern: String,
}

/// An uploader that appends to a file.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct FileUploader {
    /// On unless set to false.
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// File to append to. It's created if missing.
    pub path: String,
    /// Only metrics whose path matches this regex are written.
    #[serde(default = "match_all")]
    pub pattern: String,
}

/// An uploader that sends OTLP to a collector.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct OtlpUploader {
    /// On unless set to false.
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// The collector's OTLP/gRPC URL, e.g. `http://collector:4317`.
    pub endpoint: String,
    /// Only metrics whose path matches this regex are sent.
    #[serde(default = "match_all")]
    pub pattern: String,
}

/// The text format an OpenMetrics push uploader sends.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TextFormat {
    /// OpenMetrics 1.0: timestamps in seconds, ends with `# EOF`.
    #[default]
    OpenMetrics,
    /// Prometheus text 0.0.4: timestamps in milliseconds.
    Prometheus,
}

/// An uploader that POSTs OpenMetrics text to a URL.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct OpenMetricsUploader {
    /// On unless set to false.
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// Where to POST, e.g. `http://pushgateway:9091/metrics/job/syphon`.
    pub url: String,
    /// `openmetrics` or `prometheus` (text 0.0.4).
    #[serde(default)]
    pub format: TextFormat,
    /// Send sample timestamps. Off by default: the Pushgateway rejects them.
    #[serde(default)]
    pub timestamps: bool,
    /// Only metrics whose path matches this regex are sent.
    #[serde(default = "match_all")]
    pub pattern: String,
}

fn five_minutes() -> Duration {
    Duration::from_secs(300)
}

/// An uploader that serves `/metrics` for Prometheus to scrape.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ExporterUploader {
    /// On unless set to false.
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// `host:port` to serve on.
    pub listen: String,
    /// Series not updated for this long are dropped from the page.
    #[serde(default = "five_minutes", with = "duration")]
    pub expire: Duration,
    /// Only metrics whose path matches this regex are served.
    #[serde(default = "match_all")]
    pub pattern: String,
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn uploader_defaults() {
        let config: Config =
            toml::from_str("[[uploader.tcp]]\nhost = \"h\"\nport = 2004").expect("uploader parses");
        let [tcp] = config.uploader.tcp.try_into().expect("one uploader");
        assert!(tcp.enabled);
        assert_eq!(tcp.pattern, ".*");
    }
}

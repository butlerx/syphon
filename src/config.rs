//! The TOML configuration. Every section is optional; missing ones take the defaults.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{num::NonZeroUsize, path::Path, time::Duration};

use crate::Error;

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

impl Config {
    /// Read and parse a config file.
    ///
    /// # Errors
    ///
    /// Fails if the file can't be read or isn't valid config.
    pub fn load(path: &Path) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path).map_err(|source| Error::ReadConfig {
            path: path.to_owned(),
            source,
        })?;
        toml::from_str(&text).map_err(|source| Error::ParseConfig {
            path: path.to_owned(),
            source: Box::new(source),
        })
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

/// Durations as friendly strings (`1m30s`, `30s`, `250ms`), which also accepts
/// the Go-style format syphon-go used. Formatted compactly, e.g. `1m 30s`.
mod duration {
    use super::{Deserialize, Deserializer, Duration, Serializer};
    use jiff::SignedDuration;

    pub(super) fn serialize<S: Serializer>(value: &Duration, s: S) -> Result<S::Ok, S::Error> {
        let friendly = SignedDuration::try_from(*value).map_err(serde::ser::Error::custom)?;
        s.collect_str(&format_args!("{friendly:#}"))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let text = String::deserialize(d)?;
        parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "invalid duration {text:?}: use a positive duration such as \"1m30s\" or \"500ms\""
            ))
        })
    }

    /// A non-negative duration in jiff's friendly format.
    pub(super) fn parse(text: &str) -> Option<Duration> {
        text.parse::<SignedDuration>()
            .ok()
            .and_then(|d| Duration::try_from(d).ok())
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
    fn durations_parse() {
        for (text, millis) in [
            ("1h", 3_600_000),
            ("1m30s", 90_000),
            ("1m0s", 60_000),
            ("45s", 45_000),
            ("250ms", 250),
            ("1.5s", 1_500),
        ] {
            assert_eq!(
                duration::parse(text),
                Some(Duration::from_millis(millis)),
                "{text}"
            );
        }
        for bad in ["", "10", "s", "1x", "-1s"] {
            assert_eq!(duration::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn durations_serialize_compactly() {
        let config = Config::default();
        let text = toml::to_string(&config).expect("config serializes");
        assert!(text.contains("interval = \"1m\""), "{text}");
        let back: Config = toml::from_str(&text).expect("round trips");
        assert_eq!(back.metric.interval, config.metric.interval);
    }

    #[test]
    fn go_style_durations_parse() {
        let config: Config =
            toml::from_str("[metric]\ninterval = \"1m30s\"").expect("duration parses");
        assert_eq!(config.metric.interval, Duration::from_secs(90));
    }

    #[test]
    fn uploader_defaults() {
        let config: Config =
            toml::from_str("[[uploader.tcp]]\nhost = \"h\"\nport = 2004").expect("uploader parses");
        let [tcp] = config.uploader.tcp.try_into().expect("one uploader");
        assert!(tcp.enabled);
        assert_eq!(tcp.pattern, ".*");
    }

    #[test]
    fn promiscuous_mode_parses() {
        let config: Config = toml::from_str("[udp]\nmode = \"promiscuous\"").expect("mode parses");
        assert_eq!(config.udp.mode, UdpMode::Promiscuous);
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<Config>("[tcp]\nlisten_on = \"x\"").is_err());
    }
}

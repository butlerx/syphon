//! The TOML configuration. Every section is optional; missing ones take the defaults.
//!
//! Environment variables override single values from the file: `SYPHON_`, then the
//! key path with `__` between sections, e.g. `SYPHON_UDP__LISTEN=0.0.0.0:2003` or
//! `SYPHON_SHUTDOWN_TIMEOUT=10s`. Uploader lists can only be set in the file.

use std::{collections::HashMap, num::NonZeroUsize, path::Path, time::Duration};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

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
    /// Read a config file, then apply `SYPHON_` environment variables over it.
    ///
    /// # Errors
    ///
    /// Fails if the file can't be read, or the file and variables together aren't
    /// valid config.
    pub fn load(path: &Path) -> Result<Self, Error> {
        Self::load_with_env(path, None)
    }

    /// [`Config::load`], reading variables from `env` instead of the process
    /// environment when it's given.
    fn load_with_env(path: &Path, env: Option<HashMap<String, String>>) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path).map_err(|source| Error::ReadConfig {
            path: path.to_owned(),
            source,
        })?;
        config::Config::builder()
            .add_source(config::File::from_str(&text, config::FileFormat::Toml))
            .add_source(env_source().source(env))
            .build()
            .and_then(config::Config::try_deserialize)
            .map_err(|source| Error::ParseConfig {
                path: path.to_owned(),
                source: Box::new(source),
            })
    }
}

/// `SYPHON_UDP__LISTEN` sets `udp.listen`; `SYPHON_SHUTDOWN_TIMEOUT` sets
/// `shutdown-timeout`. Values that look like numbers or booleans are parsed as such.
fn env_source() -> config::Environment {
    config::Environment::with_prefix("SYPHON")
        .prefix_separator("_")
        .separator("__")
        .convert_case(config::Case::Kebab)
        .try_parsing(true)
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

    /// Load `toml` from a file with `env` as the only environment variables.
    fn load(toml: &str, env: &[(&str, &str)]) -> Result<Config, Error> {
        let file = tempfile::NamedTempFile::new().expect("temp file");
        std::fs::write(file.path(), toml).expect("write config");
        let env = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::load_with_env(file.path(), Some(env))
    }

    #[test]
    fn loads_the_shipped_config_as_toml_does() {
        let loaded = load(DEFAULT_CONFIG, &[]).expect("shipped config loads");
        let parsed: Config = toml::from_str(DEFAULT_CONFIG).expect("shipped config parses");
        assert_eq!(
            toml::to_string(&loaded).expect("serializes"),
            toml::to_string(&parsed).expect("serializes")
        );
    }

    #[test]
    fn env_overrides_the_file() {
        let config = load(
            "[udp]\nlisten = \"127.0.0.1:1\"\n[[uploader.tcp]]\nhost = \"h\"\nport = 2004",
            &[
                ("SYPHON_UDP__LISTEN", "0.0.0.0:2003"),
                ("SYPHON_UDP__ENABLED", "false"),
                ("SYPHON_SHUTDOWN_TIMEOUT", "10s"),
                ("SYPHON_OTLP__GRPC_LISTEN", "0.0.0.0:4317"),
                ("SYPHON_UPLOADER__BUFFER", "5"),
                ("SYPHON_METRIC__PREFIX", "123"),
                ("UNRELATED", "ignored"),
            ],
        )
        .expect("loads");
        assert_eq!(config.udp.listen, "0.0.0.0:2003");
        assert!(!config.udp.enabled);
        assert_eq!(config.shutdown_timeout, Duration::from_secs(10));
        assert_eq!(config.otlp.grpc_listen, "0.0.0.0:4317");
        assert_eq!(config.uploader.buffer.get(), 5);
        assert_eq!(config.metric.prefix, "123");
        assert_eq!(config.uploader.tcp.len(), 1, "file lists survive");
    }

    #[test]
    fn env_typos_and_bad_values_are_errors() {
        for (key, value) in [
            ("SYPHON_UDP__LISTN", "x"),
            ("SYPHON_UDP__ENABLED", "maybe"),
            ("SYPHON_UPLOADER__BUFFER", "0"),
        ] {
            let err = load("", &[(key, value)]).expect_err(key);
            assert!(matches!(err, Error::ParseConfig { .. }), "{key}: {err}");
        }
    }

    #[test]
    fn missing_file_is_a_read_error() {
        let err = Config::load(Path::new("/nonexistent/syphon.toml")).expect_err("no file");
        assert!(matches!(err, Error::ReadConfig { .. }), "{err}");
    }
}

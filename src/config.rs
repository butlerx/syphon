//! The TOML configuration. Every section is optional; missing ones take the defaults.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{path::Path, time::Duration};

use crate::Error;

/// Default config, printed by `syphon --print`.
pub const DEFAULT_CONFIG: &str = include_str!("../configs/config.toml");

/// The whole configuration file.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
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
    /// Where metrics are sent.
    pub uploader: Uploaders,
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
#[serde(default, deny_unknown_fields)]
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
#[serde(default, deny_unknown_fields)]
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
#[serde(default, deny_unknown_fields)]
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
#[serde(default, deny_unknown_fields)]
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
#[serde(default, deny_unknown_fields)]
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

/// Every uploader, by protocol. Each protocol can have any number.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Uploaders {
    /// Append graphite lines to a file.
    pub file: Vec<FileUploader>,
    /// carbon-clickhouse's gRPC API.
    pub grpc: Vec<NetUploader>,
    /// Graphite plaintext over TCP.
    pub tcp: Vec<NetUploader>,
    /// Graphite plaintext over UDP.
    pub udp: Vec<NetUploader>,
}

fn enabled() -> bool {
    true
}

fn match_all() -> String {
    ".*".into()
}

/// An uploader that sends to `host:port`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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

/// Durations as Go-style strings (`1m0s`, `30s`), the format the Go version used.
mod duration {
    use super::{Deserialize, Deserializer, Duration, Serializer};

    /// Units longest first, so formatting picks the largest that fits.
    const UNITS: [(&str, u64); 4] = [("h", 3_600_000), ("m", 60_000), ("s", 1_000), ("ms", 1)];

    pub(super) fn serialize<S: Serializer>(value: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format(*value))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let text = String::deserialize(d)?;
        parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "invalid duration {text:?}: use units h, m, s or ms, e.g. \"1m30s\""
            ))
        })
    }

    /// `1h2m3s`, `90s`, `500ms`: numbers each followed by a unit, summed.
    pub(super) fn parse(text: &str) -> Option<Duration> {
        let mut rest = text.trim();
        if rest.is_empty() {
            return None;
        }
        let mut millis: u64 = 0;
        while !rest.is_empty() {
            let digits = rest.find(|c: char| !c.is_ascii_digit())?;
            let (number, tail) = rest.split_at(digits);
            let unit_len = tail
                .find(|c: char| c.is_ascii_digit())
                .unwrap_or(tail.len());
            let (unit, tail) = tail.split_at(unit_len);
            let &(_, scale) = UNITS.iter().find(|(name, _)| *name == unit)?;
            millis = millis.checked_add(number.parse::<u64>().ok()?.checked_mul(scale)?)?;
            rest = tail;
        }
        Some(Duration::from_millis(millis))
    }

    /// The inverse of `parse`: `90s` becomes `1m30s`. Zero is `0s`.
    pub(super) fn format(value: Duration) -> String {
        let millis = u64::try_from(value.as_millis()).unwrap_or(u64::MAX);
        if millis == 0 {
            return "0s".into();
        }
        UNITS
            .iter()
            .fold(
                (String::new(), millis),
                |(out, left), (unit, scale)| match left / scale {
                    0 => (out, left),
                    count => (out + &count.to_string() + unit, left % scale),
                },
            )
            .0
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
    fn durations_round_trip() {
        for (text, secs) in [("1h", 3600), ("1m30s", 90), ("1m0s", 60), ("45s", 45)] {
            let parsed = duration::parse(text).expect("valid duration");
            assert_eq!(parsed, Duration::from_secs(secs), "{text}");
        }
        assert_eq!(duration::parse("250ms"), Some(Duration::from_millis(250)));
        assert_eq!(duration::format(Duration::from_secs(5400)), "1h30m");
        assert_eq!(duration::format(Duration::from_millis(1500)), "1s500ms");
        assert_eq!(duration::format(Duration::ZERO), "0s");
        for bad in ["", "10", "s", "1x", "1.5s", "-1s"] {
            assert_eq!(duration::parse(bad), None, "{bad:?}");
        }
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

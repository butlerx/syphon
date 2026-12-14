//! Durations as friendly strings (`1m30s`, `30s`, `250ms`), which also accepts
//! the Go-style format syphon-go used. Formatted compactly, e.g. `1m 30s`.

use std::time::Duration;

use jiff::SignedDuration;
use serde::{Deserialize, Deserializer, Serializer};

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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::parse;
    use crate::config::Config;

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
            assert_eq!(parse(text), Some(Duration::from_millis(millis)), "{text}");
        }
        for bad in ["", "10", "s", "1x", "-1s"] {
            assert_eq!(parse(bad), None, "{bad:?}");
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
}

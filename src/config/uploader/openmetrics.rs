//! OpenMetrics or Prometheus text pushed to a URL: `[[uploader.openmetrics]]`.

use serde::{Deserialize, Serialize};

use super::{enabled, match_all};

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

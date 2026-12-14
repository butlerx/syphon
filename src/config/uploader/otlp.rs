//! OTLP to a collector: `[[uploader.otlp]]`.

use serde::{Deserialize, Serialize};

use super::{enabled, match_all};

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

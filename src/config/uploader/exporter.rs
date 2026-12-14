//! A `/metrics` endpoint for Prometheus to scrape: `[[uploader.exporter]]`.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{enabled, match_all};
use crate::config::duration;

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

fn five_minutes() -> Duration {
    Duration::from_secs(300)
}

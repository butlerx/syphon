//! The `[metric]` section: where and how often syphon reports its own counters.

use std::time::Duration;

use educe::Educe;
use serde::{Deserialize, Serialize};

use super::{Uploaders, duration};

/// Where and how often syphon reports its own metrics.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Metric {
    /// How often they're reported, e.g. `1m0s` or `30s`.
    #[educe(Default = Duration::from_secs(60))]
    #[serde(with = "duration")]
    pub interval: Duration,
    /// Where they're sent: the same uploader lists as `[uploader]`, e.g.
    /// `[[metric.uploader.otlp]]`. With none, they go through `[uploader]`'s
    /// uploaders like any other metric.
    pub uploader: Uploaders,
}

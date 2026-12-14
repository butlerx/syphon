//! The `[metric]` section: where and how often syphon reports its own counters.

use std::time::Duration;

use educe::Educe;
use serde::{Deserialize, Serialize};

use super::duration;

/// Where and how often syphon reports its own counters.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Metric {
    /// `local` (or empty) feeds them through the uploaders like any other metric.
    /// `tcp://host:port` or `udp://host:port` sends them to that carbon endpoint only.
    #[educe(Default = "local")]
    pub endpoint: String,
    /// How often counters are reported, e.g. `1m0s` or `30s`.
    #[educe(Default = Duration::from_secs(60))]
    #[serde(with = "duration")]
    pub interval: Duration,
    /// Prefix for every internal metric. `{host}` is replaced with the hostname.
    #[educe(Default = "syphon.{host}")]
    pub prefix: String,
}

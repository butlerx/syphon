//! StatsD over UDP: `[statsd]`.

use std::time::Duration;

use educe::Educe;
use serde::{Deserialize, Serialize};

use crate::config::duration;

/// StatsD over UDP.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct StatsdReceiver {
    /// Off unless set.
    pub enabled: bool,
    /// `host:port` to listen on.
    #[educe(Default = "127.0.0.1:8125")]
    pub listen: String,
    /// How often aggregates are flushed, e.g. `10s`.
    #[serde(with = "duration")]
    #[educe(Default = Duration::from_secs(10))]
    pub interval: Duration,
    /// Percentiles reported for timers, histograms and distributions.
    #[educe(Default = vec![90.0, 95.0, 99.0])]
    pub percentiles: Vec<f64>,
}

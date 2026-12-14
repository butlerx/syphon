//! OpenMetrics or Prometheus text pushed over HTTP: `[openmetrics]`.

use educe::Educe;
use serde::{Deserialize, Serialize};

/// OpenMetrics or Prometheus text pushed over HTTP.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct OpenMetricsReceiver {
    /// Off unless set.
    pub enabled: bool,
    /// `host:port` to listen on. Clients can POST or PUT to any path.
    #[educe(Default = "127.0.0.1:2007")]
    pub listen: String,
}

//! Prometheus remote write over HTTP: `[prometheus]`.

use educe::Educe;
use serde::{Deserialize, Serialize};

/// Prometheus remote write over HTTP.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct PrometheusReceiver {
    /// Off unless set.
    pub enabled: bool,
    /// `host:port` to listen on. Prometheus can post to any path.
    #[educe(Default = "127.0.0.1:2006")]
    pub listen: String,
}

//! Graphite lines read from a file once at start-up: `[file]`.

use educe::Educe;
use serde::{Deserialize, Serialize};

/// Graphite lines read from a file once at start-up.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct FileReceiver {
    /// Off unless set.
    pub enabled: bool,
    /// File to read.
    #[educe(Default = "metrics.txt")]
    pub path: String,
}

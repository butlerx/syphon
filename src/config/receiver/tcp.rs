//! Graphite plaintext over TCP: `[tcp]`.

use educe::Educe;
use serde::{Deserialize, Serialize};

/// Graphite plaintext over TCP.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct TcpReceiver {
    /// On by default.
    #[educe(Default = true)]
    pub enabled: bool,
    /// `host:port` to listen on.
    #[educe(Default = "127.0.0.1:2003")]
    pub listen: String,
}

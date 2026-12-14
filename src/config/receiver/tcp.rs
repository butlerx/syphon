//! Graphite plaintext over TCP: `[tcp]`.

use educe::Educe;
use serde::{Deserialize, Serialize};

use super::ListenMode;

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
    /// `normal` or `promiscuous`.
    pub mode: ListenMode,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn promiscuous_mode_parses() {
        let config: Config = toml::from_str("[tcp]\nmode = \"promiscuous\"").expect("mode parses");
        assert_eq!(config.tcp.mode, ListenMode::Promiscuous);
    }
}

//! Graphite plaintext over UDP: `[udp]`.

use educe::Educe;
use serde::{Deserialize, Serialize};

/// How the UDP receiver gets its packets.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UdpMode {
    /// Bind the port like any server.
    #[default]
    Normal,
    /// Copy packets sent to the port from a raw socket, so another process can
    /// own the port. Linux only, and needs `CAP_NET_RAW`.
    Promiscuous,
}

/// Graphite plaintext over UDP.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct UdpReceiver {
    /// On by default.
    #[educe(Default = true)]
    pub enabled: bool,
    /// `host:port` to listen on.
    #[educe(Default = "127.0.0.1:2003")]
    pub listen: String,
    /// `normal` or `promiscuous`.
    pub mode: UdpMode,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn promiscuous_mode_parses() {
        let config: Config = toml::from_str("[udp]\nmode = \"promiscuous\"").expect("mode parses");
        assert_eq!(config.udp.mode, UdpMode::Promiscuous);
    }
}

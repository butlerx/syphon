//! Uploaders that send to `host:port`: `[[uploader.tcp]]`, `udp`, `grpc` and `statsd`.

use serde::{Deserialize, Serialize};

use super::{enabled, match_all};

/// An uploader that sends to `host:port`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct NetUploader {
    /// On unless set to false.
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// Remote host.
    pub host: String,
    /// Remote port.
    pub port: u16,
    /// Only metrics whose path matches this regex are sent.
    #[serde(default = "match_all")]
    pub pattern: String,
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn uploader_defaults() {
        let config: Config =
            toml::from_str("[[uploader.tcp]]\nhost = \"h\"\nport = 2004").expect("uploader parses");
        let [tcp] = config.uploader.tcp.try_into().expect("one uploader");
        assert!(tcp.enabled);
        assert_eq!(tcp.pattern, ".*");
    }
}

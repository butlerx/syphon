//! Loading: the `--config` file, then `SYPHON_` environment variables over it.

use std::{collections::HashMap, path::Path};

use super::Config;
use crate::Error;

impl Config {
    /// Read a config file, then apply `SYPHON_` environment variables over it.
    ///
    /// # Errors
    ///
    /// Fails if the file can't be read, or the file and variables together aren't
    /// valid config.
    pub fn load(path: &Path) -> Result<Self, Error> {
        Self::load_with_env(path, None)
    }

    /// [`Config::load`], reading variables from `env` instead of the process
    /// environment when it's given.
    fn load_with_env(path: &Path, env: Option<HashMap<String, String>>) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path).map_err(|source| Error::ReadConfig {
            path: path.to_owned(),
            source,
        })?;
        config::Config::builder()
            .add_source(config::File::from_str(&text, config::FileFormat::Toml))
            .add_source(env_source().source(env))
            .build()
            .and_then(config::Config::try_deserialize)
            .map_err(|source| Error::ParseConfig {
                path: path.to_owned(),
                source: Box::new(source),
            })
    }
}

/// `SYPHON_UDP__LISTEN` sets `udp.listen`; `SYPHON_SHUTDOWN_TIMEOUT` sets
/// `shutdown-timeout`. Values that look like numbers or booleans are parsed as such.
fn env_source() -> config::Environment {
    config::Environment::with_prefix("SYPHON")
        .prefix_separator("_")
        .separator("__")
        .convert_case(config::Case::Kebab)
        .try_parsing(true)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::config::DEFAULT_CONFIG;

    /// Load `toml` from a file with `env` as the only environment variables.
    fn load(toml: &str, env: &[(&str, &str)]) -> Result<Config, Error> {
        let file = tempfile::NamedTempFile::new().expect("temp file");
        std::fs::write(file.path(), toml).expect("write config");
        let env = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::load_with_env(file.path(), Some(env))
    }

    #[test]
    fn loads_the_shipped_config_as_toml_does() {
        let loaded = load(DEFAULT_CONFIG, &[]).expect("shipped config loads");
        let parsed: Config = toml::from_str(DEFAULT_CONFIG).expect("shipped config parses");
        assert_eq!(
            toml::to_string(&loaded).expect("serializes"),
            toml::to_string(&parsed).expect("serializes")
        );
    }

    #[test]
    fn env_overrides_the_file() {
        let config = load(
            "[udp]\nlisten = \"127.0.0.1:1\"\n[[uploader.tcp]]\nhost = \"h\"\nport = 2004",
            &[
                ("SYPHON_UDP__LISTEN", "0.0.0.0:2003"),
                ("SYPHON_UDP__ENABLED", "false"),
                ("SYPHON_SHUTDOWN_TIMEOUT", "10s"),
                ("SYPHON_OTLP__GRPC_LISTEN", "0.0.0.0:4317"),
                ("SYPHON_UPLOADER__BUFFER", "5"),
                ("SYPHON_METRIC__PREFIX", "123"),
                ("UNRELATED", "ignored"),
            ],
        )
        .expect("loads");
        assert_eq!(config.udp.listen, "0.0.0.0:2003");
        assert!(!config.udp.enabled);
        assert_eq!(config.shutdown_timeout, Duration::from_secs(10));
        assert_eq!(config.otlp.grpc_listen, "0.0.0.0:4317");
        assert_eq!(config.uploader.buffer.get(), 5);
        assert_eq!(config.metric.prefix, "123");
        assert_eq!(config.uploader.tcp.len(), 1, "file lists survive");
    }

    #[test]
    fn env_typos_and_bad_values_are_errors() {
        for (key, value) in [
            ("SYPHON_UDP__LISTN", "x"),
            ("SYPHON_UDP__ENABLED", "maybe"),
            ("SYPHON_UPLOADER__BUFFER", "0"),
        ] {
            let err = load("", &[(key, value)]).expect_err(key);
            assert!(matches!(err, Error::ParseConfig { .. }), "{key}: {err}");
        }
    }

    #[test]
    fn missing_file_is_a_read_error() {
        let err = Config::load(Path::new("/nonexistent/syphon.toml")).expect_err("no file");
        assert!(matches!(err, Error::ReadConfig { .. }), "{err}");
    }
}

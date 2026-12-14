use std::{io, path::PathBuf};

/// Everything that stops syphon from starting or running.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The config file couldn't be read.
    #[error("reading config {path}: {source}")]
    ReadConfig {
        /// The config file.
        path: PathBuf,
        /// Why it couldn't be read.
        source: io::Error,
    },
    /// The config file, with `SYPHON_` environment variables applied, isn't valid.
    #[error("parsing config {path} and SYPHON_ variables: {source}")]
    ParseConfig {
        /// The config file.
        path: PathBuf,
        /// What's wrong with it.
        source: Box<config::ConfigError>,
    },
    /// An uploader's `pattern` isn't a valid regex.
    #[error("invalid pattern {pattern:?}: {source}")]
    Pattern {
        /// The pattern from the config.
        pattern: String,
        /// Why it's invalid.
        source: Box<regex::Error>,
    },
    /// `metric.endpoint` isn't `local`, `tcp://host:port` or `udp://host:port`.
    #[error(
        "invalid metric endpoint {0:?}: use \"local\", \"tcp://host:port\" or \"udp://host:port\""
    )]
    MetricEndpoint(String),
    /// A gRPC uploader's address isn't a valid URI.
    #[error("invalid grpc address {address}: {source}")]
    GrpcAddress {
        /// `host:port` from the config.
        address: String,
        /// Why it's invalid.
        source: tonic::transport::Error,
    },
    /// A StatsD uploader's address can't be used.
    #[error("invalid statsd address {address}: {source}")]
    StatsdAddress {
        /// `host:port` from the config.
        address: String,
        /// Why it can't be used.
        source: io::Error,
    },
    /// A receiver failed: usually it couldn't bind its address.
    #[error("{receiver} receiver on {address}: {source}")]
    Receiver {
        /// Which receiver.
        receiver: &'static str,
        /// What it listens on.
        address: String,
        /// What went wrong.
        source: io::Error,
    },
}

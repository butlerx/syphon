//! The `[uploader]` section: where metrics are sent. Each protocol is a list,
//! with one module per uploader type.

mod exporter;
mod file;
mod net;
mod openmetrics;
mod otlp;

use std::num::NonZeroUsize;

use educe::Educe;
use serde::{Deserialize, Serialize};

pub use exporter::ExporterUploader;
pub use file::FileUploader;
pub use net::NetUploader;
pub use openmetrics::{OpenMetricsUploader, TextFormat};
pub use otlp::OtlpUploader;

/// Every uploader, by protocol. Each protocol can have any number.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Uploaders {
    /// Metrics each uploader holds while its destination is slow or down. When
    /// full, the oldest are dropped.
    #[educe(Default = NonZeroUsize::new(100_000).expect("not zero"))]
    pub buffer: NonZeroUsize,
    /// Append graphite lines to a file.
    pub file: Vec<FileUploader>,
    /// carbon-clickhouse's gRPC API.
    pub grpc: Vec<NetUploader>,
    /// Graphite plaintext over TCP.
    pub tcp: Vec<NetUploader>,
    /// Graphite plaintext over UDP.
    pub udp: Vec<NetUploader>,
    /// OpenTelemetry metrics over OTLP/gRPC.
    pub otlp: Vec<OtlpUploader>,
    /// OpenMetrics text pushed over HTTP, e.g. to a Pushgateway.
    pub openmetrics: Vec<OpenMetricsUploader>,
    /// Serve the latest value of each series on `/metrics` for Prometheus to scrape.
    pub exporter: Vec<ExporterUploader>,
    /// StatsD gauges over UDP, with DogStatsD tags.
    pub statsd: Vec<NetUploader>,
}

fn enabled() -> bool {
    true
}

fn match_all() -> String {
    ".*".into()
}

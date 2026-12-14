//! OpenTelemetry metrics over OTLP: `[otlp]`.

use educe::Educe;
use serde::{Deserialize, Serialize};

/// OpenTelemetry metrics over OTLP.
#[derive(Clone, Debug, Deserialize, Serialize, Educe)]
#[educe(Default)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct OtlpReceiver {
    /// Off unless set.
    pub enabled: bool,
    /// `host:port` for OTLP/gRPC. Empty turns it off.
    #[educe(Default = "127.0.0.1:4317")]
    pub grpc_listen: String,
    /// `host:port` for OTLP/HTTP (protobuf, `POST /v1/metrics`). Empty turns it off.
    #[educe(Default = "127.0.0.1:4318")]
    pub http_listen: String,
}

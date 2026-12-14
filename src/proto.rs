//! Protobuf messages, written out by hand so the build needs no protoc.

/// carbon-clickhouse's gRPC API:
/// <https://github.com/go-graphite/carbon-clickhouse/blob/master/grpc/carbon.proto>
pub(crate) mod carbon {
    /// `carbon.Point`
    #[derive(Clone, PartialEq, prost::Message)]
    pub(crate) struct Point {
        #[prost(uint32, tag = "1")]
        pub(crate) timestamp: u32,
        #[prost(double, tag = "2")]
        pub(crate) value: f64,
    }

    /// `carbon.Metric`
    #[derive(Clone, PartialEq, prost::Message)]
    pub(crate) struct Metric {
        #[prost(string, tag = "1")]
        pub(crate) metric: String,
        #[prost(message, repeated, tag = "2")]
        pub(crate) points: Vec<Point>,
    }

    /// `carbon.Payload`
    #[derive(Clone, PartialEq, prost::Message)]
    pub(crate) struct Payload {
        #[prost(message, repeated, tag = "1")]
        pub(crate) metrics: Vec<Metric>,
    }

    /// `google.protobuf.Empty`
    #[derive(Clone, Copy, PartialEq, prost::Message)]
    pub(crate) struct Empty {}

    /// The RPC path of `Carbon.Store`.
    pub(crate) const STORE: &str = "/carbon.Carbon/Store";
}

/// The parts of Prometheus remote write 1.0 that syphon reads:
/// <https://github.com/prometheus/prometheus/blob/main/prompb/remote.proto>
pub(crate) mod prometheus {
    /// `prometheus.WriteRequest`. Metadata (field 3) is skipped.
    #[derive(Clone, PartialEq, prost::Message)]
    pub(crate) struct WriteRequest {
        #[prost(message, repeated, tag = "1")]
        pub(crate) timeseries: Vec<TimeSeries>,
    }

    /// `prometheus.TimeSeries`. Exemplars and histograms are skipped.
    #[derive(Clone, PartialEq, prost::Message)]
    pub(crate) struct TimeSeries {
        #[prost(message, repeated, tag = "1")]
        pub(crate) labels: Vec<Label>,
        #[prost(message, repeated, tag = "2")]
        pub(crate) samples: Vec<Sample>,
    }

    /// `prometheus.Label`
    #[derive(Clone, PartialEq, prost::Message)]
    pub(crate) struct Label {
        #[prost(string, tag = "1")]
        pub(crate) name: String,
        #[prost(string, tag = "2")]
        pub(crate) value: String,
    }

    /// `prometheus.Sample`
    #[derive(Clone, Copy, PartialEq, prost::Message)]
    pub(crate) struct Sample {
        #[prost(double, tag = "1")]
        pub(crate) value: f64,
        /// Milliseconds since the epoch.
        #[prost(int64, tag = "2")]
        pub(crate) timestamp: i64,
    }
}

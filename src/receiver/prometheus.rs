//! Prometheus remote write 1.0: snappy-compressed protobuf `WriteRequest`s over HTTP.

use std::collections::BTreeMap;

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::StatusCode,
    routing::{any, get},
};
use prost::Message;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{Publisher, receiver_error, rejection::Rejection};
use crate::{
    Error, format::graphite::escape, format::proto::prometheus::WriteRequest, metric::Metric,
};

const INFO: &str = "syphon: Prometheus remote write receiver. POST snappy-compressed WriteRequests to any path.\n\
see https://prometheus.io/docs/prometheus/latest/configuration/configuration/#remote_write\n";

pub(super) async fn serve(
    listen: String,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let listener = TcpListener::bind(&listen)
        .await
        .map_err(receiver_error("prometheus", &listen))?;
    tracing::info!(receiver = "prometheus", %listen, "receiver listening");
    let app = Router::new()
        .route("/", get(async || INFO))
        .fallback(any(write))
        .with_state(publisher);
    crate::http::serve(listener, app, shutdown)
        .await
        .map_err(receiver_error("prometheus", &listen))
}

async fn write(State(publisher): State<Publisher>, body: Bytes) -> Result<StatusCode, Rejection> {
    publisher.publish(metrics(decode(&body)?));
    Ok(StatusCode::NO_CONTENT)
}

fn decode(body: &[u8]) -> Result<WriteRequest, Rejection> {
    // Snappy states the decoded size up front; refuse a bomb before allocating.
    let size = snap::raw::decompress_len(body).map_err(Rejection::Snappy)?;
    if size > crate::http::BODY_LIMIT {
        return Err(Rejection::TooLarge(size));
    }
    let raw = snap::raw::Decoder::new()
        .decompress_vec(body)
        .map_err(Rejection::Snappy)?;
    Ok(WriteRequest::decode(raw.as_slice())?)
}

/// One metric per sample. `__name__` becomes the path and the other labels tags,
/// escaped so they can't break graphite's `;` and `=` syntax. NaN samples (stale
/// markers) and series with no name are dropped.
fn metrics(request: WriteRequest) -> impl Iterator<Item = Metric> {
    request.timeseries.into_iter().flat_map(|series| {
        let (names, labels): (Vec<_>, Vec<_>) = series
            .labels
            .into_iter()
            .partition(|label| label.name == "__name__");
        let path = names.into_iter().next().map(|label| escape(&label.value));
        let tags: BTreeMap<_, _> = labels
            .into_iter()
            .map(|label| (escape(&label.name), escape(&label.value)))
            .collect();
        series
            .samples
            .into_iter()
            .filter(|sample| !sample.value.is_nan())
            .filter_map(move |sample| {
                Some(Metric {
                    path: path.clone()?,
                    tags: tags.clone(),
                    value: sample.value,
                    timestamp: u64::try_from(sample.timestamp / 1000).ok()?,
                })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::proto::prometheus::{Label, Sample, TimeSeries};

    fn label(name: &str, value: &str) -> Label {
        Label {
            name: name.into(),
            value: value.into(),
        }
    }

    fn request() -> WriteRequest {
        WriteRequest {
            timeseries: vec![
                TimeSeries {
                    labels: vec![
                        label("job", "node"),
                        label("__name__", "up"),
                        label("path", "/a b"),
                    ],
                    samples: vec![
                        Sample {
                            value: 1.0,
                            timestamp: 1_700_000_000_123,
                        },
                        Sample {
                            value: f64::NAN,
                            timestamp: 1_700_000_001_000,
                        },
                    ],
                },
                TimeSeries {
                    labels: vec![label("job", "nameless")],
                    samples: vec![Sample {
                        value: 2.0,
                        timestamp: 0,
                    }],
                },
            ],
        }
    }

    #[test]
    fn converts_samples_to_metrics() {
        let [m] = metrics(request())
            .collect::<Vec<_>>()
            .try_into()
            .expect("one usable sample");
        assert_eq!(
            crate::format::graphite::line(&m),
            "up;job=node;path=%2Fa%20b 1 1700000000\n"
        );
    }

    #[test]
    fn decodes_snappy_protobuf() {
        let body = snap::raw::Encoder::new()
            .compress_vec(&request().encode_to_vec())
            .expect("snappy compresses");
        // NaN != NaN, so compare the re-encoded bytes.
        assert_eq!(
            decode(&body).expect("decodes").encode_to_vec(),
            request().encode_to_vec()
        );
        assert!(decode(b"not snappy").is_err());
    }
}

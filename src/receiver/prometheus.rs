//! Prometheus remote write 1.0: snappy-compressed protobuf `WriteRequest`s over HTTP.

use std::{collections::BTreeMap, fmt::Write};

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

use super::{Publisher, receiver_error};
use crate::{Error, metric::Metric, proto::prometheus::WriteRequest};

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
    log::info!("prometheus receiver listening on {listen}");
    let app = Router::new()
        .route("/", get(async || INFO))
        .fallback(any(write))
        .with_state(publisher);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
        .map_err(receiver_error("prometheus", &listen))
}

async fn write(State(publisher): State<Publisher>, body: Bytes) -> (StatusCode, String) {
    match decode(&body) {
        Ok(request) => {
            publisher.publish(metrics(request));
            (StatusCode::NO_CONTENT, String::new())
        }
        Err(err) => {
            log::debug!("prometheus receiver: bad request: {err}");
            (StatusCode::BAD_REQUEST, err)
        }
    }
}

fn decode(body: &[u8]) -> Result<WriteRequest, String> {
    let raw = snap::raw::Decoder::new()
        .decompress_vec(body)
        .map_err(|err| format!("snappy: {err}"))?;
    WriteRequest::decode(raw.as_slice()).map_err(|err| format!("protobuf: {err}"))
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

/// Percent-encode everything outside RFC 3986's unreserved set, as the Go version did.
fn escape(text: &str) -> String {
    text.bytes()
        .fold(String::with_capacity(text.len()), |mut out, byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                out.push(char::from(byte));
            } else {
                write!(out, "%{byte:02X}").expect("writing to a String never fails");
            }
            out
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::prometheus::{Label, Sample, TimeSeries};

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
        assert_eq!(m.to_string(), "up;job=node;path=%2Fa%20b 1 1700000000\n");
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

    #[test]
    fn escape_keeps_unreserved() {
        assert_eq!(escape("a-b_c.d~E9"), "a-b_c.d~E9");
        assert_eq!(escape("a;b=c"), "a%3Bb%3Dc");
    }
}

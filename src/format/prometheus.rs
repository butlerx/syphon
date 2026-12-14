//! Prometheus remote write 1.0: a snappy-compressed protobuf `WriteRequest`.

use std::collections::BTreeMap;

use prost::Message;

use crate::{
    format::{graphite::escape, proto::prometheus::WriteRequest},
    metric::Metric,
};

/// Why a body isn't a usable `WriteRequest`. Each message says what the sender
/// should fix.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DecodeError {
    /// Not valid snappy.
    #[error("body is not snappy-compressed: {0}")]
    Snappy(#[from] snap::Error),
    /// Snappy that would decode past the limit.
    #[error("snappy body decodes to {size} bytes, over the {limit} byte limit")]
    TooLarge { size: usize, limit: usize },
    /// Not a valid protobuf `WriteRequest`.
    #[error("body is not a valid protobuf message: {0}")]
    Protobuf(#[from] prost::DecodeError),
}

/// Decode a request body. Snappy states the decoded size up front, so a body
/// that would decode past `limit` bytes is refused before allocating.
pub(crate) fn decode(body: &[u8], limit: usize) -> Result<WriteRequest, DecodeError> {
    let size = snap::raw::decompress_len(body)?;
    if size > limit {
        return Err(DecodeError::TooLarge { size, limit });
    }
    let raw = snap::raw::Decoder::new().decompress_vec(body)?;
    Ok(WriteRequest::decode(raw.as_slice())?)
}

/// One metric per sample. `__name__` becomes the path and the other labels tags,
/// escaped so they can't break graphite's `;` and `=` syntax. NaN samples (stale
/// markers) and series with no name are dropped.
pub(crate) fn metrics(request: WriteRequest) -> impl Iterator<Item = Metric> {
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
                    ..Metric::default()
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
            decode(&body, usize::MAX).expect("decodes").encode_to_vec(),
            request().encode_to_vec()
        );
        assert!(matches!(
            decode(b"not snappy", usize::MAX),
            Err(DecodeError::Snappy(_))
        ));
        assert!(matches!(
            decode(&body, 8),
            Err(DecodeError::TooLarge { limit: 8, .. })
        ));
    }
}

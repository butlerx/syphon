//! Converting between OTLP metrics and syphon's metrics.
//!
//! Inbound, every data point becomes one or more metrics. Gauges and sums keep the
//! OTLP name. Histograms and summaries use Prometheus's suffixes (`_count`, `_sum`,
//! `_bucket` with an `le` tag, a `quantile` tag), so the same series look alike
//! whether they arrived as OTLP, Prometheus or OpenMetrics. Resource and data point
//! attributes become tags; a data point's attribute wins over its resource's.
//!
//! Outbound, every metric becomes a gauge with its tags as attributes.

use std::collections::BTreeMap;

use num_traits::ToPrimitive;

use opentelemetry_proto::tonic::{
    collector::metrics::v1::ExportMetricsServiceRequest,
    common::v1::{AnyValue, KeyValue, any_value},
    metrics::v1::{
        Gauge, HistogramDataPoint, Metric as OtlpMetric, NumberDataPoint, ResourceMetrics,
        ScopeMetrics, SummaryDataPoint, metric::Data, number_data_point,
    },
    resource::v1::Resource,
};

use crate::{format::graphite::escape, metric::Metric};

/// `DataPointFlags.FLAG_NO_RECORDED_VALUE`: the point is a gap, not a value.
const NO_RECORDED_VALUE: u32 = 1;

type Tags = BTreeMap<String, String>;

/// Every metric in an export request.
pub(crate) fn from_request(request: ExportMetricsServiceRequest, now: u64) -> Vec<Metric> {
    request
        .resource_metrics
        .into_iter()
        .flat_map(|rm| {
            let resource = rm.resource.map(|r| tags(&r.attributes)).unwrap_or_default();
            rm.scope_metrics
                .into_iter()
                .flat_map(|sm| sm.metrics)
                .flat_map(move |m| from_metric(m, &resource, now))
        })
        .collect()
}

fn from_metric(metric: OtlpMetric, resource: &Tags, now: u64) -> Vec<Metric> {
    let series = Series {
        name: &metric.name,
        resource,
        now,
    };
    match metric.data {
        Some(Data::Gauge(Gauge { data_points })) => numbers(&series, &data_points),
        Some(Data::Sum(sum)) => numbers(&series, &sum.data_points),
        Some(Data::Histogram(h)) => h
            .data_points
            .iter()
            .filter(|p| p.flags & NO_RECORDED_VALUE == 0)
            .flat_map(|p| histogram(&series, p))
            .collect(),
        Some(Data::ExponentialHistogram(h)) => h
            .data_points
            .iter()
            .filter(|p| p.flags & NO_RECORDED_VALUE == 0)
            .flat_map(|p| {
                let time = p.time_unix_nano;
                [series.point("_count", &p.attributes, None, count_f64(p.count), time)]
                    .into_iter()
                    .chain(
                        p.sum
                            .map(|sum| series.point("_sum", &p.attributes, None, sum, time)),
                    )
            })
            .collect(),
        Some(Data::Summary(s)) => s
            .data_points
            .iter()
            .filter(|p| p.flags & NO_RECORDED_VALUE == 0)
            .flat_map(|p| summary(&series, p))
            .collect(),
        None => Vec::new(),
    }
}

/// What every point of one OTLP metric shares.
struct Series<'a> {
    name: &'a str,
    resource: &'a Tags,
    now: u64,
}

impl Series<'_> {
    fn point(
        &self,
        suffix: &str,
        attributes: &[KeyValue],
        extra: Option<(&str, String)>,
        value: f64,
        time: u64,
    ) -> Metric {
        let mut all = self.resource.clone();
        all.extend(tags(attributes));
        all.extend(extra.map(|(k, v)| (k.to_owned(), escape(&v))));
        Metric {
            path: format!("{}{suffix}", self.name),
            tags: all,
            value,
            timestamp: seconds(time, self.now),
        }
    }
}

/// Gauge and sum points with a value.
fn numbers(series: &Series<'_>, points: &[NumberDataPoint]) -> Vec<Metric> {
    points
        .iter()
        .filter(|p| p.flags & NO_RECORDED_VALUE == 0)
        .filter_map(|p| {
            let value = match p.value? {
                number_data_point::Value::AsDouble(v) => v,
                // Rounds past 2^53, which graphite stores as f64 anyway.
                number_data_point::Value::AsInt(v) => v.to_f64()?,
            };
            Some(series.point("", &p.attributes, None, value, p.time_unix_nano))
        })
        .collect()
}

/// `_bucket` per bound (cumulative, as Prometheus `le` buckets are), `_count`, `_sum`.
fn histogram(series: &Series<'_>, p: &HistogramDataPoint) -> Vec<Metric> {
    let time = p.time_unix_nano;
    let bounds = p
        .explicit_bounds
        .iter()
        .map(|b| bound(*b))
        .chain(["+Inf".to_owned()]);
    let cumulative = p.bucket_counts.iter().scan(0_u64, |total, count| {
        *total += count;
        Some(*total)
    });
    bounds
        .zip(cumulative)
        .map(|(le, count)| {
            series.point(
                "_bucket",
                &p.attributes,
                Some(("le", le)),
                count_f64(count),
                time,
            )
        })
        .chain([series.point("_count", &p.attributes, None, count_f64(p.count), time)])
        .chain(
            p.sum
                .map(|sum| series.point("_sum", &p.attributes, None, sum, time)),
        )
        .collect()
}

/// One series per quantile, `_count` and `_sum`.
fn summary(series: &Series<'_>, p: &SummaryDataPoint) -> Vec<Metric> {
    let time = p.time_unix_nano;
    p.quantile_values
        .iter()
        .map(|q| {
            series.point(
                "",
                &p.attributes,
                Some(("quantile", bound(q.quantile))),
                q.value,
                time,
            )
        })
        .chain([
            series.point("_count", &p.attributes, None, count_f64(p.count), time),
            series.point("_sum", &p.attributes, None, p.sum, time),
        ])
        .collect()
}

/// Counts as f64: exact up to 2^53, and graphite values are f64.
fn count_f64(count: u64) -> f64 {
    count.to_f64().unwrap_or(f64::MAX)
}

/// A bucket bound or quantile as a tag value, e.g. `0.5`, `+Inf`.
fn bound(value: f64) -> String {
    if value.is_infinite() {
        if value > 0.0 { "+Inf" } else { "-Inf" }.to_owned()
    } else {
        value.to_string()
    }
}

/// Scalar attributes as escaped tags. Arrays, maps and bytes are skipped.
fn tags(attributes: &[KeyValue]) -> Tags {
    attributes
        .iter()
        .filter_map(|kv| {
            let value = match kv.value.as_ref()?.value.as_ref()? {
                any_value::Value::StringValue(s) => s.clone(),
                any_value::Value::BoolValue(b) => b.to_string(),
                any_value::Value::IntValue(i) => i.to_string(),
                any_value::Value::DoubleValue(d) => d.to_string(),
                _ => return None,
            };
            Some((escape(&kv.key), escape(&value)))
        })
        .collect()
}

/// Nanoseconds to seconds; OTLP's zero means unset.
fn seconds(nanos: u64, now: u64) -> u64 {
    match nanos {
        0 => now,
        n => n / 1_000_000_000,
    }
}

/// An export request carrying `metrics` as gauges from a `syphon` resource.
pub(crate) fn to_request<'a>(
    metrics: impl IntoIterator<Item = &'a Metric>,
) -> ExportMetricsServiceRequest {
    let metrics = metrics
        .into_iter()
        .map(|m| OtlpMetric {
            name: m.path.clone(),
            data: Some(Data::Gauge(Gauge {
                data_points: vec![NumberDataPoint {
                    attributes: m.tags.iter().map(|(k, v)| string_attribute(k, v)).collect(),
                    time_unix_nano: m.timestamp.saturating_mul(1_000_000_000),
                    value: Some(number_data_point::Value::AsDouble(m.value)),
                    ..NumberDataPoint::default()
                }],
            })),
            ..OtlpMetric::default()
        })
        .collect();
    ExportMetricsServiceRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: Some(Resource {
                attributes: vec![string_attribute("service.name", "syphon")],
                ..Resource::default()
            }),
            scope_metrics: vec![ScopeMetrics {
                metrics,
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }],
    }
}

fn string_attribute(key: &str, value: &str) -> KeyValue {
    KeyValue {
        key: key.to_owned(),
        value: Some(AnyValue {
            value: Some(any_value::Value::StringValue(value.to_owned())),
        }),
        ..KeyValue::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry_proto::tonic::metrics::v1::{Histogram, Sum};

    const NOW: u64 = 1_700_000_000;
    const T: u64 = 1_600_000_000_000_000_000;

    fn request(metrics: Vec<OtlpMetric>) -> ExportMetricsServiceRequest {
        ExportMetricsServiceRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: Some(Resource {
                    attributes: vec![
                        string_attribute("service.name", "api"),
                        string_attribute("env", "prod"),
                    ],
                    ..Resource::default()
                }),
                scope_metrics: vec![ScopeMetrics {
                    metrics,
                    ..ScopeMetrics::default()
                }],
                ..ResourceMetrics::default()
            }],
        }
    }

    fn lines(metrics: &[Metric]) -> Vec<String> {
        let mut lines: Vec<_> = metrics.iter().map(crate::format::graphite::line).collect();
        lines.sort();
        lines
    }

    #[test]
    fn sums_and_gauges_keep_their_name() {
        let sum = OtlpMetric {
            name: "http.requests".into(),
            data: Some(Data::Sum(Sum {
                data_points: vec![
                    NumberDataPoint {
                        attributes: vec![
                            string_attribute("env", "dev"),
                            string_attribute("route", "/a"),
                        ],
                        time_unix_nano: T,
                        value: Some(number_data_point::Value::AsInt(7)),
                        ..NumberDataPoint::default()
                    },
                    NumberDataPoint {
                        flags: NO_RECORDED_VALUE,
                        value: Some(number_data_point::Value::AsInt(1)),
                        ..NumberDataPoint::default()
                    },
                ],
                ..Sum::default()
            })),
            ..OtlpMetric::default()
        };
        assert_eq!(
            lines(&from_request(request(vec![sum]), NOW)),
            ["http.requests;env=dev;route=%2Fa;service.name=api 7 1600000000\n"]
        );
    }

    #[test]
    fn histograms_become_cumulative_buckets() {
        let histogram = OtlpMetric {
            name: "latency".into(),
            data: Some(Data::Histogram(Histogram {
                data_points: vec![HistogramDataPoint {
                    count: 6,
                    sum: Some(1.5),
                    bucket_counts: vec![1, 2, 3],
                    explicit_bounds: vec![0.1, 1.0],
                    ..HistogramDataPoint::default()
                }],
                ..Histogram::default()
            })),
            ..OtlpMetric::default()
        };
        assert_eq!(
            lines(&from_request(request(vec![histogram]), NOW)),
            [
                format!("latency_bucket;env=prod;le=%2BInf;service.name=api 6 {NOW}\n"),
                format!("latency_bucket;env=prod;le=0.1;service.name=api 1 {NOW}\n"),
                format!("latency_bucket;env=prod;le=1;service.name=api 3 {NOW}\n"),
                format!("latency_count;env=prod;service.name=api 6 {NOW}\n"),
                format!("latency_sum;env=prod;service.name=api 1.5 {NOW}\n"),
            ]
        );
    }

    #[test]
    fn round_trips_through_a_request() {
        let metric = Metric {
            path: "a.b".into(),
            tags: [("k".to_owned(), "v".to_owned())].into(),
            value: 2.5,
            timestamp: 42,
        };
        let back = from_request(to_request([&metric]), NOW);
        assert_eq!(lines(&back), ["a.b;k=v;service.name=syphon 2.5 42\n"]);
    }
}

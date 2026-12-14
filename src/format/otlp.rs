//! Converting between OTLP metrics and syphon's metrics.
//!
//! Inbound, every data point becomes one or more metrics. Gauges and sums keep the
//! OTLP name. Histograms and summaries use Prometheus's suffixes (`_count`, `_sum`,
//! `_bucket` with an `le` tag, a `quantile` tag), so the same series look alike
//! whether they arrived as OTLP, Prometheus or OpenMetrics. Resource and data point
//! attributes become tags; a data point's attribute wins over its resource's.
//!
//! Outbound, metrics keep their kind where OTLP has one (see [`to_request`]),
//! with their tags as attributes.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use num_traits::ToPrimitive;

use opentelemetry_proto::tonic::{
    collector::metrics::v1::ExportMetricsServiceRequest,
    common::v1::{AnyValue, KeyValue, any_value},
    metrics::v1::{
        AggregationTemporality, Gauge, Histogram, HistogramDataPoint, Metric as OtlpMetric,
        NumberDataPoint, ResourceMetrics, ScopeMetrics, Sum, Summary, SummaryDataPoint,
        metric::Data, number_data_point, summary_data_point::ValueAtQuantile,
    },
    resource::v1::Resource,
};

use crate::{
    format::unit::ucum,
    metric::{Kind, Metric},
};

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
                .flat_map(move |m| from_metric(&m, &resource, now))
        })
        .collect()
}

/// Monotonic cumulative sums are counters, cumulative histograms histograms,
/// and exponential histograms (only `_count` and `_sum` survive) summaries. Anything
/// with delta temporality restarts each export, so it's a gauge.
fn from_metric(metric: &OtlpMetric, resource: &Tags, now: u64) -> Vec<Metric> {
    let description: Option<Arc<str>> =
        (!metric.description.is_empty()).then(|| metric.description.as_str().into());
    let unit: Option<Arc<str>> = (!metric.unit.is_empty()).then(|| metric.unit.as_str().into());
    let series = |kind| Series {
        name: &metric.name,
        resource,
        now,
        kind,
        description: description.clone(),
        unit: unit.clone(),
    };
    let cumulative = |temporality: i32, kind| {
        if temporality == AggregationTemporality::Cumulative as i32 {
            kind
        } else {
            Kind::Gauge
        }
    };
    match &metric.data {
        Some(Data::Gauge(Gauge { data_points })) => numbers(&series(Kind::Gauge), data_points),
        Some(Data::Sum(sum)) => {
            let kind = if sum.is_monotonic {
                cumulative(sum.aggregation_temporality, Kind::Counter)
            } else {
                Kind::Gauge
            };
            numbers(&series(kind), &sum.data_points)
        }
        Some(Data::Histogram(h)) => {
            let series = series(cumulative(h.aggregation_temporality, Kind::Histogram));
            h.data_points
                .iter()
                .filter(|p| p.flags & NO_RECORDED_VALUE == 0)
                .flat_map(|p| histogram(&series, p))
                .collect()
        }
        Some(Data::ExponentialHistogram(h)) => {
            let series = series(cumulative(h.aggregation_temporality, Kind::Summary));
            h.data_points
                .iter()
                .filter(|p| p.flags & NO_RECORDED_VALUE == 0)
                .flat_map(|p| {
                    let time = p.time_unix_nano;
                    let tags = series.tags(&p.attributes);
                    [series.point("_count", &tags, None, count_f64(p.count), time)]
                        .into_iter()
                        .chain(
                            p.sum
                                .map(|sum| series.point("_sum", &tags, None, sum, time)),
                        )
                        .collect::<Vec<_>>()
                })
                .collect()
        }
        Some(Data::Summary(s)) => {
            let series = series(Kind::Summary);
            s.data_points
                .iter()
                .filter(|p| p.flags & NO_RECORDED_VALUE == 0)
                .flat_map(|p| summary(&series, p))
                .collect()
        }
        None => Vec::new(),
    }
}

/// What every point of one OTLP metric shares.
struct Series<'a> {
    name: &'a str,
    resource: &'a Tags,
    now: u64,
    kind: Kind,
    description: Option<Arc<str>>,
    unit: Option<Arc<str>>,
}

impl Series<'_> {
    /// A data point's tags: the resource's, then the point's own. Built once
    /// per data point and shared by every series it makes.
    fn tags(&self, attributes: &[KeyValue]) -> Tags {
        let mut all = self.resource.clone();
        all.extend(tags(attributes));
        all
    }

    fn point(
        &self,
        suffix: &str,
        tags: &Tags,
        extra: Option<(&str, String)>,
        value: f64,
        time: u64,
    ) -> Metric {
        let mut all = tags.clone();
        all.extend(extra.map(|(k, v)| (k.to_owned(), v)));
        Metric {
            path: format!("{}{suffix}", self.name),
            tags: all,
            value,
            timestamp: seconds(time, self.now),
            kind: self.kind,
            description: self.description.clone(),
            unit: self.unit.clone(),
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
            Some(series.point(
                "",
                &series.tags(&p.attributes),
                None,
                value,
                p.time_unix_nano,
            ))
        })
        .collect()
}

/// `_bucket` per bound (cumulative, as Prometheus `le` buckets are), `_count`, `_sum`.
fn histogram(series: &Series<'_>, p: &HistogramDataPoint) -> Vec<Metric> {
    let time = p.time_unix_nano;
    let tags = series.tags(&p.attributes);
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
        .map(|(le, count)| series.point("_bucket", &tags, Some(("le", le)), count_f64(count), time))
        .chain([series.point("_count", &tags, None, count_f64(p.count), time)])
        .chain(
            p.sum
                .map(|sum| series.point("_sum", &tags, None, sum, time)),
        )
        .collect()
}

/// One series per quantile, `_count` and `_sum`.
fn summary(series: &Series<'_>, p: &SummaryDataPoint) -> Vec<Metric> {
    let time = p.time_unix_nano;
    let tags = series.tags(&p.attributes);
    p.quantile_values
        .iter()
        .map(|q| {
            series.point(
                "",
                &tags,
                Some(("quantile", bound(q.quantile))),
                q.value,
                time,
            )
        })
        .chain([
            series.point("_count", &tags, None, count_f64(p.count), time),
            series.point("_sum", &tags, None, p.sum, time),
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
            Some((kv.key.clone(), value))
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

/// An export request for `metrics` from a `syphon` resource.
///
/// Counters become cumulative monotonic sums, and gauges and untyped metrics
/// gauges. Histogram and summary series are regrouped into data points, by
/// family, tags and timestamp; a group missing a part in this batch (its
/// `+Inf` bucket, `_count` or `_sum`) is sent as gauges instead.
pub(crate) fn to_request<'a>(
    metrics: impl IntoIterator<Item = &'a Metric>,
) -> ExportMetricsServiceRequest {
    let mut out = Numbers::default();
    let mut groups: BTreeMap<GroupKey<'a>, Group<'a>> = BTreeMap::new();
    for metric in metrics {
        match group_key(metric) {
            Some(key) => groups.entry(key).or_default().parts.push(metric),
            None => out.add(metric),
        }
    }
    for (key, group) in groups {
        match group.assemble(&key) {
            Some(metric) => out.metrics.push(metric),
            None => group.parts.iter().for_each(|m| out.add(m)),
        }
    }
    let out = out.metrics;
    ExportMetricsServiceRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: Some(Resource {
                attributes: vec![string_attribute("service.name", "syphon")],
                ..Resource::default()
            }),
            scope_metrics: vec![ScopeMetrics {
                metrics: out,
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }],
    }
}

/// A counter as a cumulative monotonic sum; anything else as a gauge.
/// OTLP metrics being built, with gauges and counters of one name sharing a
/// metric: one entry with many data points, not one metric per point.
#[derive(Default)]
struct Numbers<'a> {
    metrics: Vec<OtlpMetric>,
    /// Where each name's gauge or counter is in `metrics`.
    index: HashMap<(&'a str, bool), usize>,
}

impl<'a> Numbers<'a> {
    fn add(&mut self, m: &'a Metric) {
        let key = (m.path.as_str(), m.kind == Kind::Counter);
        let existing = self
            .index
            .get(&key)
            .and_then(|i| self.metrics.get_mut(*i))
            .and_then(|metric| match &mut metric.data {
                Some(Data::Sum(Sum { data_points, .. }) | Data::Gauge(Gauge { data_points })) => {
                    Some(data_points)
                }
                _ => None,
            });
        if let Some(points) = existing {
            points.push(number_point(m));
        } else {
            self.index.insert(key, self.metrics.len());
            self.metrics.push(number_metric(m));
        }
    }
}

fn number_point(m: &Metric) -> NumberDataPoint {
    NumberDataPoint {
        attributes: attributes(m.tags.iter()),
        time_unix_nano: nanos(m.timestamp),
        value: Some(number_data_point::Value::AsDouble(m.value)),
        ..NumberDataPoint::default()
    }
}

fn number_metric(m: &Metric) -> OtlpMetric {
    let data_points = vec![number_point(m)];
    let data = if m.kind == Kind::Counter {
        Data::Sum(Sum {
            data_points,
            aggregation_temporality: AggregationTemporality::Cumulative as i32,
            is_monotonic: true,
        })
    } else {
        Data::Gauge(Gauge { data_points })
    };
    OtlpMetric {
        name: m.path.clone(),
        description: description(m),
        unit: unit(m),
        data: Some(data),
        ..OtlpMetric::default()
    }
}

/// One histogram or summary point: kind, family, tags but `le`/`quantile`, time.
type GroupKey<'a> = (u8, String, Vec<(&'a str, &'a str)>, u64);

/// The point a histogram or summary series belongs to; `None` for other kinds.
fn group_key(m: &Metric) -> Option<GroupKey<'_>> {
    let (rank, suffixes): (u8, &[&str]) = match m.kind {
        Kind::Histogram => (0, &["_bucket", "_count", "_sum"]),
        Kind::Summary => (1, &["_count", "_sum"]),
        _ => return None,
    };
    let family = suffixes
        .iter()
        .find_map(|s| m.path.strip_suffix(s))
        .unwrap_or(&m.path)
        .to_owned();
    let tags = m
        .tags
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "le" | "quantile"))
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    Some((rank, family, tags, m.timestamp))
}

/// The flattened series of one histogram or summary point.
#[derive(Default)]
struct Group<'a> {
    parts: Vec<&'a Metric>,
}

impl Group<'_> {
    fn part(&self, family: &str, suffix: &str) -> Option<&Metric> {
        self.parts
            .iter()
            .copied()
            .find(|m| m.path.strip_prefix(family) == Some(suffix))
    }

    /// The whole point as one OTLP metric, if every part is here.
    fn assemble(&self, (rank, family, tags, timestamp): &GroupKey<'_>) -> Option<OtlpMetric> {
        let count = self.part(family, "_count")?;
        let sum = self.part(family, "_sum")?.value;
        let attributes = attributes(tags.iter().map(|(k, v)| (*k, *v)));
        let time_unix_nano = nanos(*timestamp);
        let data = if *rank == 0 {
            let mut buckets: Vec<(f64, f64)> = self
                .parts
                .iter()
                .filter(|m| m.path.strip_prefix(family.as_str()) == Some("_bucket"))
                .map(|m| Some((parse_bound(m.tags.get("le")?)?, m.value)))
                .collect::<Option<_>>()?;
            buckets.sort_by(|a, b| a.0.total_cmp(&b.0));
            if buckets.last().is_none_or(|(le, _)| *le != f64::INFINITY) {
                return None;
            }
            // Prometheus buckets are cumulative; OTLP's count each bucket alone.
            let counts = buckets
                .iter()
                .scan(0.0, |below, (_, total)| {
                    let own = (total - *below).max(0.0);
                    *below = *total;
                    Some(own.to_u64().unwrap_or(0))
                })
                .collect();
            Data::Histogram(Histogram {
                data_points: vec![HistogramDataPoint {
                    attributes,
                    time_unix_nano,
                    count: count.value.to_u64()?,
                    sum: Some(sum),
                    bucket_counts: counts,
                    explicit_bounds: buckets[..buckets.len() - 1].iter().map(|b| b.0).collect(),
                    ..HistogramDataPoint::default()
                }],
                aggregation_temporality: AggregationTemporality::Cumulative as i32,
            })
        } else {
            let quantile_values = self
                .parts
                .iter()
                .filter(|m| m.path == *family)
                .map(|m| {
                    Some(ValueAtQuantile {
                        quantile: parse_bound(m.tags.get("quantile")?)?,
                        value: m.value,
                    })
                })
                .collect::<Option<_>>()?;
            Data::Summary(Summary {
                data_points: vec![SummaryDataPoint {
                    attributes,
                    time_unix_nano,
                    count: count.value.to_u64()?,
                    sum,
                    quantile_values,
                    ..SummaryDataPoint::default()
                }],
            })
        };
        Some(OtlpMetric {
            name: family.clone(),
            description: description(count),
            unit: unit(count),
            data: Some(data),
            ..OtlpMetric::default()
        })
    }
}

/// A bucket bound or quantile tag: `0.5`, `+Inf`.
fn parse_bound(text: &str) -> Option<f64> {
    match text {
        "+Inf" => Some(f64::INFINITY),
        "-Inf" => Some(f64::NEG_INFINITY),
        text => text.parse().ok(),
    }
}

fn attributes<'a>(
    tags: impl Iterator<Item = (impl AsRef<str> + 'a, impl AsRef<str> + 'a)>,
) -> Vec<KeyValue> {
    tags.map(|(k, v)| string_attribute(k.as_ref(), v.as_ref()))
        .collect()
}

fn description(m: &Metric) -> String {
    m.description.as_deref().unwrap_or_default().to_owned()
}

/// The unit as a UCUM code, as OTLP expects: `seconds` from OpenMetrics is `s`.
fn unit(m: &Metric) -> String {
    m.unit.as_deref().map(ucum).unwrap_or_default().to_owned()
}

fn nanos(seconds: u64) -> u64 {
    seconds.saturating_mul(1_000_000_000)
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
            ["http.requests;env=dev;route=/a;service.name=api 7 1600000000\n"]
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
                format!("latency_bucket;env=prod;le=+Inf;service.name=api 6 {NOW}\n"),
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
            ..Metric::default()
        };
        let back = from_request(to_request([&metric]), NOW);
        assert_eq!(lines(&back), ["a.b;k=v;service.name=syphon 2.5 42\n"]);
    }

    #[test]
    fn tags_round_trip_unescaped() {
        let metric = Metric {
            path: "a".into(),
            tags: [("route".to_owned(), "/a b".to_owned())].into(),
            ..Metric::default()
        };
        let back = from_request(to_request([&metric]), NOW);
        let back = from_request(to_request(&back), NOW);
        assert_eq!(back[0].tags["route"], "/a b");
    }

    fn kinds(metrics: &[Metric]) -> Vec<(String, Kind, Option<&str>)> {
        let mut kinds: Vec<_> = metrics
            .iter()
            .map(|m| (m.path.clone(), m.kind, m.description.as_deref()))
            .collect();
        kinds.sort_by(|a, b| a.0.cmp(&b.0));
        kinds.dedup();
        kinds
    }

    fn sum(name: &str, monotonic: bool, temporality: AggregationTemporality) -> OtlpMetric {
        OtlpMetric {
            name: name.into(),
            description: format!("about {name}"),
            data: Some(Data::Sum(Sum {
                data_points: vec![NumberDataPoint {
                    value: Some(number_data_point::Value::AsDouble(1.0)),
                    ..NumberDataPoint::default()
                }],
                is_monotonic: monotonic,
                aggregation_temporality: temporality as i32,
            })),
            ..OtlpMetric::default()
        }
    }

    #[test]
    fn only_monotonic_cumulative_sums_are_counters() {
        let metrics = from_request(
            request(vec![
                sum("total", true, AggregationTemporality::Cumulative),
                sum("delta", true, AggregationTemporality::Delta),
                sum("level", false, AggregationTemporality::Cumulative),
            ]),
            NOW,
        );
        assert_eq!(
            kinds(&metrics),
            [
                ("delta".into(), Kind::Gauge, Some("about delta")),
                ("level".into(), Kind::Gauge, Some("about level")),
                ("total".into(), Kind::Counter, Some("about total")),
            ]
        );
    }

    #[test]
    fn counters_go_out_as_monotonic_sums() {
        let counter = Metric {
            path: "requests".into(),
            value: 3.0,
            kind: Kind::Counter,
            description: Some("Requests.".into()),
            ..Metric::default()
        };
        let request = to_request([&counter]);
        let [m] = request.resource_metrics[0].scope_metrics[0]
            .metrics
            .clone()
            .try_into()
            .expect("one metric");
        assert_eq!(m.description, "Requests.");
        let Some(Data::Sum(sum)) = m.data else {
            panic!("not a sum: {m:?}")
        };
        assert!(sum.is_monotonic);
        assert_eq!(
            sum.aggregation_temporality,
            AggregationTemporality::Cumulative as i32
        );
        assert_eq!(kinds(&from_request(request, NOW))[0].1, Kind::Counter);
    }

    #[test]
    fn units_go_out_as_ucum() {
        let metric = |unit: &str| Metric {
            path: unit.into(),
            unit: Some(unit.into()),
            ..Metric::default()
        };
        let request = to_request([&metric("seconds"), &metric("{request}")]);
        let mut units: Vec<_> = request.resource_metrics[0].scope_metrics[0]
            .metrics
            .iter()
            .map(|m| m.unit.as_str())
            .collect();
        units.sort_unstable();
        assert_eq!(units, ["s", "{request}"]);
        let back = from_request(request, NOW);
        assert!(back.iter().any(|m| m.unit.as_deref() == Some("s")));
    }

    fn latency() -> OtlpMetric {
        OtlpMetric {
            name: "latency".into(),
            description: "Seconds.".into(),
            data: Some(Data::Histogram(Histogram {
                data_points: vec![HistogramDataPoint {
                    attributes: vec![string_attribute("route", "/a")],
                    time_unix_nano: T,
                    count: 6,
                    sum: Some(1.5),
                    bucket_counts: vec![1, 2, 3],
                    explicit_bounds: vec![0.1, 1.0],
                    ..HistogramDataPoint::default()
                }],
                aggregation_temporality: AggregationTemporality::Cumulative as i32,
            })),
            ..OtlpMetric::default()
        }
    }

    #[test]
    fn histograms_are_reassembled_on_the_way_out() {
        let first = from_request(request(vec![latency()]), NOW);
        assert!(first.iter().all(|m| m.kind == Kind::Histogram));
        let out = to_request(&first);
        let [m] = out.resource_metrics[0].scope_metrics[0]
            .metrics
            .clone()
            .try_into()
            .expect("one histogram");
        assert_eq!(
            (m.name.as_str(), m.description.as_str()),
            ("latency", "Seconds.")
        );
        let Some(Data::Histogram(h)) = m.data else {
            panic!("not a histogram: {m:?}")
        };
        let [p] = h.data_points.try_into().expect("one point");
        assert_eq!(p.bucket_counts, [1, 2, 3]);
        assert_eq!(p.explicit_bounds, [0.1, 1.0]);
        assert_eq!((p.count, p.sum), (6, Some(1.5)));
    }

    #[test]
    fn incomplete_histograms_go_out_as_gauges() {
        let parts: Vec<_> = from_request(request(vec![latency()]), NOW)
            .into_iter()
            .filter(|m| m.path != "latency_count")
            .collect();
        let out = to_request(&parts);
        let metrics = &out.resource_metrics[0].scope_metrics[0].metrics;
        let points: Vec<usize> = metrics
            .iter()
            .map(|m| match &m.data {
                Some(Data::Gauge(g)) => g.data_points.len(),
                other => panic!("not a gauge: {other:?}"),
            })
            .collect();
        // The buckets share one metric; the sum has its own.
        assert_eq!(points.iter().sum::<usize>(), parts.len());
        assert_eq!(metrics.len(), 2);
    }

    #[test]
    fn points_of_one_name_share_a_metric() {
        let point = |dc: &str| Metric {
            path: "cpu".into(),
            tags: [("dc".to_owned(), dc.to_owned())].into(),
            value: 1.0,
            kind: Kind::Gauge,
            ..Metric::default()
        };
        let counter = Metric {
            kind: Kind::Counter,
            ..point("x")
        };
        let metrics = [point("a"), point("b"), counter];
        let out = to_request(&metrics);
        let metrics = &out.resource_metrics[0].scope_metrics[0].metrics;
        let shapes: Vec<_> = metrics
            .iter()
            .map(|m| match &m.data {
                Some(Data::Gauge(g)) => ("gauge", g.data_points.len()),
                Some(Data::Sum(s)) => ("sum", s.data_points.len()),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(shapes, [("gauge", 2), ("sum", 1)]);
    }

    #[test]
    fn summaries_are_reassembled_on_the_way_out() {
        let part = |path: &str, quantile: Option<&str>, value| Metric {
            path: path.into(),
            tags: quantile
                .map(|q| ("quantile".to_owned(), q.to_owned()))
                .into_iter()
                .collect(),
            value,
            kind: Kind::Summary,
            ..Metric::default()
        };
        let parts = [
            part("rpc", Some("0.5"), 0.2),
            part("rpc", Some("0.99"), 0.9),
            part("rpc_count", None, 10.0),
            part("rpc_sum", None, 3.0),
        ];
        let out = to_request(&parts);
        let [m] = out.resource_metrics[0].scope_metrics[0]
            .metrics
            .clone()
            .try_into()
            .expect("one summary");
        let Some(Data::Summary(s)) = m.data else {
            panic!("not a summary: {m:?}")
        };
        let [p] = s.data_points.try_into().expect("one point");
        assert_eq!((p.count, p.sum, p.quantile_values.len()), (10, 3.0, 2));
    }
}

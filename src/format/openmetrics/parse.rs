//! Parsing OpenMetrics or Prometheus text into metrics. Sample names keep their
//! Prometheus suffixes (`_total`, `_bucket`, `_sum`, `_count`), and labels become
//! escaped tags.

use std::collections::BTreeMap;

use num_traits::ToPrimitive;
use openmetrics_parser::{
    HistogramValue, MetricNumber, MetricsExposition, OpenMetricsValue, ParseError, PrometheusValue,
    RenderableMetricValue, Sample, SummaryValue,
};

use super::Format;
use std::sync::Arc;

use crate::metric::{Kind, Metric};

/// Parse a whole exposition. OpenMetrics timestamps are in seconds, Prometheus
/// text's in milliseconds; a sample without one is stamped `now`.
///
/// The parser can panic on malformed input; the HTTP server's `CatchPanicLayer`
/// turns that into a 500.
pub(crate) fn parse(text: &str, format: Format, now: u64) -> Result<Vec<Metric>, ParseError> {
    Ok(match format {
        Format::OpenMetrics => flatten(
            openmetrics_parser::openmetrics::parse_openmetrics(text)?,
            1.0,
            now,
            openmetrics_value,
        ),
        Format::Prometheus => flatten(
            openmetrics_parser::prometheus::parse_prometheus(text)?,
            0.001,
            now,
            prometheus_value,
        ),
    })
}

/// One sample value as `(suffix, extra tag, value)` triples.
type Points = Vec<(&'static str, Option<(&'static str, String)>, f64)>;

/// Every sample of every family, typed by its value and described by the
/// family's `# HELP`.
fn flatten<T: Clone, V: RenderableMetricValue + Clone>(
    exposition: MetricsExposition<T, V>,
    timestamp_scale: f64,
    now: u64,
    points: fn(&V) -> (Kind, Points),
) -> Vec<Metric> {
    exposition
        .families
        .into_values()
        .flat_map(|family| {
            let names = family.get_label_names().to_vec();
            let name = family.family_name.clone();
            let description: Option<Arc<str>> =
                (!family.help.is_empty()).then(|| family.help.as_str().into());
            let unit: Option<Arc<str>> =
                (!family.unit.is_empty()).then(|| family.unit.as_str().into());
            family.into_iter_samples().flat_map(move |sample| {
                let base = labels(&names, &sample);
                let timestamp = sample
                    .timestamp
                    .and_then(|t| (t * timestamp_scale).to_u64())
                    .unwrap_or(now);
                let (kind, points) = points(&sample.value);
                points
                    .into_iter()
                    .map(|(suffix, extra, value)| {
                        let mut tags = base.clone();
                        tags.extend(extra.map(|(k, v)| (k.to_owned(), v)));
                        Metric {
                            path: format!("{name}{suffix}"),
                            tags,
                            value,
                            timestamp,
                            kind,
                            description: description.clone(),
                            unit: unit.clone(),
                        }
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect()
}

fn labels<V: RenderableMetricValue + Clone>(
    names: &[String],
    sample: &Sample<V>,
) -> BTreeMap<String, String> {
    sample.get_labelset().map_or_else(
        |_| names.iter().map(|n| (n.clone(), String::new())).collect(),
        |set| set.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    )
}

/// Gauge histograms, state sets and info have no syphon kind of their own:
/// their series are gauges.
fn openmetrics_value(value: &OpenMetricsValue) -> (Kind, Points) {
    match value {
        OpenMetricsValue::Unknown(n) => (Kind::Unknown, vec![("", None, n.as_f64())]),
        OpenMetricsValue::Gauge(n) | OpenMetricsValue::StateSet(n) => {
            (Kind::Gauge, vec![("", None, n.as_f64())])
        }
        OpenMetricsValue::Counter(c) => (Kind::Counter, vec![("_total", None, c.value.as_f64())]),
        OpenMetricsValue::Histogram(h) => (Kind::Histogram, histogram(h, "_sum", "_count")),
        OpenMetricsValue::GaugeHistogram(h) => (Kind::Gauge, histogram(h, "_gsum", "_gcount")),
        OpenMetricsValue::Summary(s) => (Kind::Summary, summary(s)),
        OpenMetricsValue::Info => (Kind::Gauge, vec![("_info", None, 1.0)]),
    }
}

fn prometheus_value(value: &PrometheusValue) -> (Kind, Points) {
    match value {
        PrometheusValue::Unknown(n) => (Kind::Unknown, vec![("", None, n.as_f64())]),
        PrometheusValue::Gauge(n) => (Kind::Gauge, vec![("", None, n.as_f64())]),
        // Prometheus text names counters in full, `_total` included.
        PrometheusValue::Counter(c) => (Kind::Counter, vec![("", None, c.value.as_f64())]),
        PrometheusValue::Histogram(h) => (Kind::Histogram, histogram(h, "_sum", "_count")),
        PrometheusValue::Summary(s) => (Kind::Summary, summary(s)),
    }
}

fn histogram(h: &HistogramValue, sum: &'static str, count: &'static str) -> Points {
    h.buckets
        .iter()
        .map(|b| {
            (
                "_bucket",
                Some(("le", bound(b.upper_bound))),
                b.count.as_f64(),
            )
        })
        .chain(h.sum.map(|s| (sum, None, s.as_f64())))
        .chain(h.count.and_then(|c| c.to_f64()).map(|c| (count, None, c)))
        .collect()
}

fn summary(s: &SummaryValue) -> Points {
    s.quantiles
        .iter()
        .map(|q| ("", Some(("quantile", bound(q.quantile))), q.value.as_f64()))
        .chain(s.sum.map(|v: MetricNumber| ("_sum", None, v.as_f64())))
        .chain(
            s.count
                .and_then(|c| c.to_f64())
                .map(|c| ("_count", None, c)),
        )
        .collect()
}

fn bound(value: f64) -> String {
    if value.is_infinite() {
        if value > 0.0 { "+Inf" } else { "-Inf" }.to_owned()
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000;

    fn lines(text: &str, format: Format) -> Vec<String> {
        let mut lines: Vec<_> = parse(text, format, NOW)
            .expect("parses")
            .iter()
            .map(crate::format::graphite::line)
            .collect();
        lines.sort();
        lines
    }

    #[test]
    fn parses_openmetrics() {
        let text = "# TYPE http_requests counter\n\
                    http_requests_total{code=\"200\",path=\"/a\"} 10 1600000000\n\
                    # TYPE temp gauge\n\
                    temp 21.5\n\
                    # EOF\n";
        assert_eq!(
            lines(text, Format::OpenMetrics),
            [
                "http_requests_total;code=200;path=/a 10 1600000000\n".to_owned(),
                format!("temp 21.5 {NOW}\n"),
            ]
        );
    }

    #[test]
    fn parses_prometheus_text_with_millisecond_timestamps() {
        let text = "# TYPE rpc histogram\n\
                    rpc_bucket{le=\"0.5\"} 3 1600000000000\n\
                    rpc_bucket{le=\"+Inf\"} 5 1600000000000\n\
                    rpc_sum 2.5 1600000000000\n\
                    rpc_count 5 1600000000000\n";
        assert_eq!(
            lines(text, Format::Prometheus),
            [
                "rpc_bucket;le=+Inf 5 1600000000\n",
                "rpc_bucket;le=0.5 3 1600000000\n",
                "rpc_count 5 1600000000\n",
                "rpc_sum 2.5 1600000000\n",
            ]
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse("not { metrics", Format::OpenMetrics, NOW).is_err());
    }

    #[test]
    fn keeps_units() {
        let text = "# TYPE sent_bytes counter\n\
                    # UNIT sent_bytes bytes\n\
                    sent_bytes_total 3\n\
                    # EOF\n";
        let [m] = parse(text, Format::OpenMetrics, NOW)
            .expect("parses")
            .try_into()
            .expect("one metric");
        assert_eq!(m.unit.as_deref(), Some("bytes"));
    }

    #[test]
    fn keeps_type_and_help() {
        let text = "# HELP hits Requests served.\n\
                    # TYPE hits counter\n\
                    hits_total 3\n\
                    # TYPE temp gauge\n\
                    temp 21.5\n\
                    # TYPE rpc histogram\n\
                    rpc_bucket{le=\"+Inf\"} 1\n\
                    rpc_sum 0.5\n\
                    rpc_count 1\n\
                    # EOF\n";
        let mut kinds: Vec<_> = parse(text, Format::OpenMetrics, NOW)
            .expect("parses")
            .into_iter()
            .map(|m| (m.path, m.kind, m.description))
            .collect();
        kinds.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            kinds,
            [
                (
                    "hits_total".into(),
                    Kind::Counter,
                    Some("Requests served.".into())
                ),
                ("rpc_bucket".into(), Kind::Histogram, None),
                ("rpc_count".into(), Kind::Histogram, None),
                ("rpc_sum".into(), Kind::Histogram, None),
                ("temp".into(), Kind::Gauge, None),
            ]
        );
    }
}

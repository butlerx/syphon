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
use crate::{format::graphite::escape, metric::Metric};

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

fn flatten<T: Clone, V: RenderableMetricValue + Clone>(
    exposition: MetricsExposition<T, V>,
    timestamp_scale: f64,
    now: u64,
    points: fn(&V) -> Points,
) -> Vec<Metric> {
    exposition
        .families
        .into_values()
        .flat_map(|family| {
            let names = family.get_label_names().to_vec();
            let name = family.family_name.clone();
            family.into_iter_samples().flat_map(move |sample| {
                let base = labels(&names, &sample);
                let timestamp = sample
                    .timestamp
                    .and_then(|t| (t * timestamp_scale).to_u64())
                    .unwrap_or(now);
                points(&sample.value)
                    .into_iter()
                    .map(|(suffix, extra, value)| {
                        let mut tags = base.clone();
                        tags.extend(extra.map(|(k, v)| (k.to_owned(), escape(&v))));
                        Metric {
                            path: format!("{name}{suffix}"),
                            tags,
                            value,
                            timestamp,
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
        |_| names.iter().map(|n| (escape(n), String::new())).collect(),
        |set| set.iter().map(|(k, v)| (escape(k), escape(v))).collect(),
    )
}

fn openmetrics_value(value: &OpenMetricsValue) -> Points {
    match value {
        OpenMetricsValue::Unknown(n)
        | OpenMetricsValue::Gauge(n)
        | OpenMetricsValue::StateSet(n) => {
            vec![("", None, n.as_f64())]
        }
        OpenMetricsValue::Counter(c) => vec![("_total", None, c.value.as_f64())],
        OpenMetricsValue::Histogram(h) => histogram(h, "_sum", "_count"),
        OpenMetricsValue::GaugeHistogram(h) => histogram(h, "_gsum", "_gcount"),
        OpenMetricsValue::Summary(s) => summary(s),
        OpenMetricsValue::Info => vec![("_info", None, 1.0)],
    }
}

fn prometheus_value(value: &PrometheusValue) -> Points {
    match value {
        PrometheusValue::Unknown(n) | PrometheusValue::Gauge(n) => vec![("", None, n.as_f64())],
        // Prometheus text names counters in full, `_total` included.
        PrometheusValue::Counter(c) => vec![("", None, c.value.as_f64())],
        PrometheusValue::Histogram(h) => histogram(h, "_sum", "_count"),
        PrometheusValue::Summary(s) => summary(s),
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
                "http_requests_total;code=200;path=%2Fa 10 1600000000\n".to_owned(),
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
                "rpc_bucket;le=%2BInf 5 1600000000\n",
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
}

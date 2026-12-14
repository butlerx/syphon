//! Rendering metrics as OpenMetrics or Prometheus text.

use std::fmt::Write;

use super::Format;
use crate::metric::Metric;

/// Whether sample lines carry their timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Timestamps {
    /// `name value timestamp`, in the format's unit.
    Include,
    /// `name value`: the reader stamps samples itself, as a scrape does.
    Omit,
}

impl From<bool> for Timestamps {
    fn from(include: bool) -> Self {
        if include { Self::Include } else { Self::Omit }
    }
}

/// Which names a character set applies to.
#[derive(Clone, Copy)]
enum Name {
    /// A metric name: `[a-zA-Z0-9_:]`.
    Metric,
    /// A label name: `[a-zA-Z0-9_]`.
    Label,
}

/// One sample line: `name{label="value",...} value [timestamp]`.
///
/// Graphite paths allow characters OpenMetrics names don't, so anything outside
/// `[a-zA-Z0-9_:]` becomes `_`: `app.requests` is exposed as `app_requests`.
fn line(out: &mut String, metric_name: &str, metric: &Metric, timestamp: Option<Format>) {
    out.push_str(metric_name);
    if !metric.tags.is_empty() {
        out.push('{');
        metric
            .tags
            .iter()
            .enumerate()
            .for_each(|(i, (key, value))| {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&name(key, Name::Label));
                out.push_str("=\"");
                escape_value(out, value);
                out.push('"');
            });
        out.push('}');
    }
    out.push(' ');
    number(out, metric.value);
    match timestamp {
        Some(Format::OpenMetrics) => write!(out, " {}", metric.timestamp),
        Some(Format::Prometheus) => write!(out, " {}000", metric.timestamp),
        None => Ok(()),
    }
    .expect("writing to a String never fails");
    out.push('\n');
}

/// A whole exposition. Samples are sorted by name, so each family's lines are
/// together as both formats require.
pub(crate) fn exposition<'a>(
    metrics: impl IntoIterator<Item = &'a Metric>,
    format: Format,
    timestamps: Timestamps,
) -> String {
    let mut named: Vec<_> = metrics
        .into_iter()
        .map(|metric| (name(&metric.path, Name::Metric), metric))
        .collect();
    named.sort_by(|a, b| a.0.cmp(&b.0));
    let timestamp = (timestamps == Timestamps::Include).then_some(format);
    let mut out = named.iter().fold(String::new(), |mut out, (name, metric)| {
        line(&mut out, name, metric, timestamp);
        out
    });
    if format == Format::OpenMetrics {
        out.push_str("# EOF\n");
    }
    out
}

/// A valid metric or label name: anything else becomes `_`, and a leading
/// digit gets a `_` before it.
fn name(raw: &str, kind: Name) -> String {
    let valid = |c: char| {
        c.is_ascii_alphanumeric() || c == '_' || (c == ':' && matches!(kind, Name::Metric))
    };
    let cleaned: String = raw
        .chars()
        .map(|c| if valid(c) { c } else { '_' })
        .collect();
    match cleaned.chars().next() {
        Some(first) if !first.is_ascii_digit() => cleaned,
        _ => format!("_{cleaned}"),
    }
}

fn escape_value(out: &mut String, value: &str) {
    value.chars().for_each(|c| match c {
        '\\' => out.push_str("\\\\"),
        '"' => out.push_str("\\\""),
        '\n' => out.push_str("\\n"),
        c => out.push(c),
    });
}

fn number(out: &mut String, value: f64) {
    if value.is_nan() {
        out.push_str("NaN");
    } else if value.is_infinite() {
        out.push_str(if value > 0.0 { "+Inf" } else { "-Inf" });
    } else {
        write!(out, "{value}").expect("writing to a String never fails");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn metric(path: &str, tags: &[(&str, &str)], value: f64) -> Metric {
        Metric {
            path: path.into(),
            tags: tags
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect::<BTreeMap<_, _>>(),
            value,
            timestamp: 1_700_000_000,
        }
    }

    #[test]
    fn renders_names_labels_and_values() {
        let m = metric(
            "app.requests-total",
            &[("dc", "x\"y"), ("9host", "a\\b")],
            2.5,
        );
        assert_eq!(
            exposition([&m], Format::Prometheus, Timestamps::Omit),
            "app_requests_total{_9host=\"a\\\\b\",dc=\"x\\\"y\"} 2.5\n"
        );
    }

    #[test]
    fn renders_timestamps_and_special_values() {
        let metrics = [
            metric("a", &[], f64::NAN),
            metric("1b", &[], f64::NEG_INFINITY),
        ];
        assert_eq!(
            exposition(&metrics, Format::OpenMetrics, Timestamps::Include),
            "_1b -Inf 1700000000\na NaN 1700000000\n# EOF\n"
        );
        assert_eq!(
            exposition(&metrics, Format::Prometheus, Timestamps::Include),
            "_1b -Inf 1700000000000\na NaN 1700000000000\n"
        );
    }

    #[test]
    fn dotted_names_and_tags_become_underscores() {
        let m = metric(
            "syphon.uploader.send.duration_bucket",
            &[
                ("host.name", "h"),
                ("le", "0.5"),
                ("otel.component.name", "tcp.0"),
            ],
            3.0,
        );
        assert_eq!(
            exposition([&m], Format::Prometheus, Timestamps::Omit),
            "syphon_uploader_send_duration_bucket{host_name=\"h\",le=\"0.5\",otel_component_name=\"tcp.0\"} 3\n"
        );
    }
}

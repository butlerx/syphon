//! Rendering metrics as OpenMetrics or Prometheus text.

use std::{collections::BTreeMap, fmt::Write};

use super::Format;
use crate::{
    format::unit,
    metric::{Kind, Metric},
};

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

/// One sample, placed in its family.
struct Sample<'a> {
    family: String,
    /// The unit as a word, which the family name ends with.
    unit: Option<String>,
    name: String,
    /// The tags that name the point: all but `le` and `quantile`.
    point: BTreeMap<&'a str, &'a str>,
    /// Buckets and quantiles first, in bound order, then `_count`, then `_sum`.
    rank: (u8, f64),
    metric: &'a Metric,
}

impl<'a> Sample<'a> {
    fn new(metric: &'a Metric) -> Self {
        let raw = name(&metric.path, Name::Metric);
        let suffixes: &[&str] = match metric.kind {
            Kind::Counter => &["_total"],
            Kind::Histogram => &["_bucket", "_count", "_sum"],
            Kind::Summary => &["_count", "_sum"],
            Kind::Gauge | Kind::Unknown => &[],
        };
        let (base, suffix) = suffixes
            .iter()
            .find_map(|s| raw.strip_suffix(s).map(|base| (base, *s)))
            .unwrap_or((&raw, ""));
        // The family name ends with its unit: `request.duration` in seconds is
        // `request_duration_seconds`, its buckets `..._seconds_bucket`.
        let unit = metric.unit.as_deref().and_then(unit::word);
        let family = match &unit {
            Some(unit) if !base.ends_with(&format!("_{unit}")) => format!("{base}_{unit}"),
            _ => base.to_owned(),
        };
        // Counter samples end in `_total`, which the family name drops.
        let name = if metric.kind == Kind::Counter {
            format!("{family}_total")
        } else {
            format!("{family}{suffix}")
        };
        let bound = ["le", "quantile"]
            .iter()
            .find_map(|tag| metric.tags.get(*tag))
            .map(|b| match b.as_str() {
                "+Inf" => f64::INFINITY,
                "-Inf" => f64::NEG_INFINITY,
                b => b.parse().unwrap_or(f64::NAN),
            });
        let rank = match (bound, name.strip_prefix(&family)) {
            (Some(bound), _) => (0, bound),
            (None, Some("_count")) => (1, 0.0),
            (None, Some("_sum")) => (2, 0.0),
            _ => (0, 0.0),
        };
        let point = metric
            .tags
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "le" | "quantile"))
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        Self {
            family,
            unit,
            name,
            point,
            rank,
            metric,
        }
    }

    fn order(&self, other: &Self) -> std::cmp::Ordering {
        (&self.family, &self.point, self.rank.0)
            .cmp(&(&other.family, &other.point, other.rank.0))
            .then(self.rank.1.total_cmp(&other.rank.1))
            .then_with(|| self.name.cmp(&other.name))
    }
}

/// The `# TYPE` keyword for a kind. Unknown has none: both formats read a
/// family without `# TYPE` as untyped.
fn type_name(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Counter => Some("counter"),
        Kind::Gauge => Some("gauge"),
        Kind::Histogram => Some("histogram"),
        Kind::Summary => Some("summary"),
        Kind::Unknown => None,
    }
}

/// A whole exposition: each family's `# HELP` (if described), `# TYPE` and,
/// in OpenMetrics, `# UNIT`, then its samples, one point's together and buckets
/// in `le` order, as both formats require. A family takes its first sample's
/// kind, description and unit.
pub(crate) fn exposition<'a>(
    metrics: impl IntoIterator<Item = &'a Metric>,
    format: Format,
    timestamps: Timestamps,
) -> String {
    let mut samples: Vec<_> = metrics.into_iter().map(Sample::new).collect();
    samples.sort_by(Sample::order);
    let timestamp = (timestamps == Timestamps::Include).then_some(format);
    let mut out = String::new();
    let mut family: Option<&str> = None;
    for sample in &samples {
        if family != Some(sample.family.as_str()) {
            family = Some(&sample.family);
            if let Some(help) = &sample.metric.description {
                write!(out, "# HELP {} ", sample.family).expect("writing to a String never fails");
                escape_help(&mut out, help, format);
                out.push('\n');
            }
            if let Some(kind) = type_name(sample.metric.kind) {
                writeln!(out, "# TYPE {} {kind}", sample.family)
                    .expect("writing to a String never fails");
            }
            // OpenMetrics only. Histograms and summaries keep the unit in their
            // name but get no `# UNIT`: openmetrics-parser, which syphon's own
            // receiver uses, rejects units on them.
            let unit_line = format == Format::OpenMetrics
                && matches!(
                    sample.metric.kind,
                    Kind::Counter | Kind::Gauge | Kind::Unknown
                );
            if let (true, Some(unit)) = (unit_line, &sample.unit) {
                writeln!(out, "# UNIT {} {unit}", sample.family)
                    .expect("writing to a String never fails");
            }
        }
        line(&mut out, &sample.name, sample.metric, timestamp);
    }
    if format == Format::OpenMetrics {
        out.push_str("# EOF\n");
    }
    out
}

/// Help text: both formats escape backslashes and newlines; OpenMetrics, which
/// quotes nothing else, escapes double quotes too.
fn escape_help(out: &mut String, help: &str, format: Format) {
    help.chars().for_each(|c| match c {
        '\\' => out.push_str("\\\\"),
        '\n' => out.push_str("\\n"),
        '"' if format == Format::OpenMetrics => out.push_str("\\\""),
        c => out.push(c),
    });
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
            ..Metric::default()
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

    fn typed(path: &str, tags: &[(&str, &str)], value: f64, kind: Kind) -> Metric {
        Metric {
            kind,
            description: Some("Requests \\ \"served\".".into()),
            ..metric(path, tags, value)
        }
    }

    #[test]
    fn counters_get_help_type_and_total() {
        let m = typed("app.requests", &[], 7.0, Kind::Counter);
        assert_eq!(
            exposition([&m], Format::Prometheus, Timestamps::Omit),
            "# HELP app_requests Requests \\\\ \"served\".\n\
             # TYPE app_requests counter\n\
             app_requests_total 7\n"
        );
        assert_eq!(
            exposition([&m], Format::OpenMetrics, Timestamps::Omit),
            "# HELP app_requests Requests \\\\ \\\"served\\\".\n\
             # TYPE app_requests counter\n\
             app_requests_total 7\n# EOF\n"
        );
    }

    #[test]
    fn units_end_family_names() {
        let unit = |path, kind, unit: &str| Metric {
            unit: Some(unit.into()),
            ..typed(path, &[], 1.0, kind)
        };
        let metrics = [
            unit("sent", Kind::Counter, "By"),
            unit("rpc_seconds_count", Kind::Histogram, "s"),
            unit("queue", Kind::Gauge, "{data_point}"),
        ];
        let text = exposition(&metrics, Format::OpenMetrics, Timestamps::Omit);
        assert!(
            text.contains(
                "# TYPE sent_bytes counter\n# UNIT sent_bytes bytes\nsent_bytes_total 1\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("# TYPE rpc_seconds histogram\nrpc_seconds_count 1\n"),
            "{text}"
        );
        assert!(text.contains("# TYPE queue gauge\nqueue 1\n"), "{text}");
        let text = exposition(&metrics, Format::Prometheus, Timestamps::Omit);
        assert!(!text.contains("# UNIT"), "{text}");
        assert!(text.contains("sent_bytes_total 1\n"), "{text}");
    }

    #[test]
    fn histogram_points_stay_together_in_bound_order() {
        let h = |path, tags: &[(&str, &str)], value| typed(path, tags, value, Kind::Histogram);
        let metrics = [
            h("rpc_sum", &[("job", "b")], 9.0),
            h("rpc_bucket", &[("job", "a"), ("le", "+Inf")], 3.0),
            h("rpc_count", &[("job", "a")], 3.0),
            h("rpc_bucket", &[("job", "a"), ("le", "10")], 2.0),
            h("rpc_bucket", &[("job", "a"), ("le", "0.5")], 1.0),
            h("rpc_sum", &[("job", "a")], 4.5),
        ];
        let text = exposition(&metrics, Format::Prometheus, Timestamps::Omit);
        let lines: Vec<_> = text.lines().skip(1).collect();
        assert_eq!(
            lines,
            [
                "# TYPE rpc histogram",
                "rpc_bucket{job=\"a\",le=\"0.5\"} 1",
                "rpc_bucket{job=\"a\",le=\"10\"} 2",
                "rpc_bucket{job=\"a\",le=\"+Inf\"} 3",
                "rpc_count{job=\"a\"} 3",
                "rpc_sum{job=\"a\"} 4.5",
                "rpc_sum{job=\"b\"} 9",
            ]
        );
    }
}

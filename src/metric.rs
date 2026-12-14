//! The metric every receiver produces and every uploader consumes.

use std::{
    collections::BTreeMap,
    fmt,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// One sample of one series. Tags are kept sorted so the graphite form is stable.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Metric {
    pub(crate) path: String,
    pub(crate) tags: BTreeMap<String, String>,
    pub(crate) value: f64,
    pub(crate) timestamp: u64,
    /// What the series measures, where its source said.
    pub(crate) kind: Kind,
    /// What the series means, where its source said: OpenMetrics `# HELP` or an
    /// OTLP description. Shared by every series of a family.
    pub(crate) description: Option<Arc<str>>,
    /// Unit of measure, as the source spelled it: a UCUM code from OTLP and
    /// syphon's own metrics (`s`), a word from OpenMetrics (`seconds`).
    pub(crate) unit: Option<Arc<str>>,
}

/// A series' type. Histograms and summaries arrive flattened, Prometheus-style:
/// `_bucket` series with an `le` tag, quantile series with a `quantile` tag, and
/// `_sum` and `_count`. Each carries its family's kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Graphite and Prometheus remote write don't say.
    #[default]
    Unknown,
    /// A value that goes up and down, or resets each interval.
    Gauge,
    /// A cumulative total that only goes up, from a fixed start.
    Counter,
    /// A flattened histogram: `_bucket`, `_sum` and `_count`.
    Histogram,
    /// A flattened summary: quantiles, `_sum` and `_count`.
    Summary,
}

/// A readable form for logs: `path{key=value,key=value} value @timestamp`, or
/// `path value @timestamp` without tags. Wire formats are in [`crate::format`].
impl fmt::Display for Metric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.path)?;
        if !self.tags.is_empty() {
            f.write_str("{")?;
            self.tags
                .iter()
                .enumerate()
                .try_for_each(|(i, (key, value))| {
                    let sep = if i == 0 { "" } else { "," };
                    write!(f, "{sep}{key}={value}")
                })?;
            f.write_str("}")?;
        }
        write!(f, " {} @{}", self.value, self.timestamp)
    }
}

/// Seconds since the epoch, the unit graphite timestamps use.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is set before 1970")
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metric(tags: &[(&str, &str)]) -> Metric {
        Metric {
            path: "cpu".into(),
            tags: tags
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            value: 3.0,
            timestamp: 1,
            ..Metric::default()
        }
    }

    #[test]
    fn displays_without_tags() {
        assert_eq!(metric(&[]).to_string(), "cpu 3 @1");
    }

    #[test]
    fn displays_tags_sorted() {
        let m = metric(&[("host", "a"), ("dc", "x")]);
        assert_eq!(m.to_string(), "cpu{dc=x,host=a} 3 @1");
    }
}

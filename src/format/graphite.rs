//! Graphite plaintext: `<path>[;tag=value...] <value> [<timestamp>]`, one metric
//! per line. Also the series names carbon-clickhouse and the exporter key on.

use std::{collections::BTreeMap, fmt::Write, sync::Arc};

use crate::metric::Metric;

/// The series name with its tags, as graphite and carbon-clickhouse expect:
/// `path;key=value;key=value`. Tags are stored as they arrived, so anything
/// graphite's syntax can't hold is percent-encoded here: see [`escape`].
pub(crate) fn series(metric: &Metric) -> String {
    metric
        .tags
        .iter()
        .fold(escape(&metric.path, Part::Path), |series, (key, value)| {
            series + ";" + &escape(key, Part::TagName) + "=" + &escape(value, Part::TagValue)
        })
}

/// One graphite plaintext line, newline included: `path;key=value value timestamp`.
pub(crate) fn line(metric: &Metric) -> String {
    format!("{} {} {}\n", series(metric), metric.value, metric.timestamp)
}

/// Graphite plaintext for a batch: one line per metric.
pub(crate) fn lines(batch: &[Arc<Metric>]) -> String {
    batch.iter().map(|m| line(m)).collect()
}

/// Parse graphite plaintext: one metric per line, `<path>[;tag=value...] <value> [<timestamp>]`.
///
/// Lines that don't parse are skipped. A missing timestamp, or `-1`, means `now`.
pub(crate) fn parse(text: &str, now: u64) -> impl Iterator<Item = Metric> + '_ {
    text.lines().filter_map(move |line| parse_line(line, now))
}

fn parse_line(line: &str, now: u64) -> Option<Metric> {
    let mut fields = line.split_whitespace();
    let (series, value, timestamp) = (fields.next()?, fields.next()?, fields.next());
    if fields.next().is_some() {
        return None;
    }
    let value = value.parse::<f64>().ok().filter(|v| v.is_finite())?;
    let timestamp = match timestamp {
        None | Some("-1") => now,
        Some(ts) => ts.parse().ok()?,
    };
    let (path, tags) = parse_series(series)?;
    Some(Metric {
        path: path.to_owned(),
        tags,
        value,
        timestamp,
        ..Metric::default()
    })
}

/// Split `path;key=value;...` into the path and its tags. Later duplicates win.
fn parse_series(series: &str) -> Option<(&str, BTreeMap<String, String>)> {
    let mut parts = series.split(';');
    let path = parts.next().filter(|p| !p.is_empty())?;
    let tags = parts
        .map(|tag| {
            tag.split_once('=')
                .filter(|(key, _)| !key.is_empty())
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
        })
        .collect::<Option<_>>()?;
    Some((path, tags))
}

/// Which part of a series a string is, each with its own forbidden characters.
#[derive(Clone, Copy)]
pub(crate) enum Part {
    Path,
    TagName,
    TagValue,
}

/// Percent-encode only what graphite's syntax forbids, so valid graphite passes
/// through unchanged: whitespace and `;` anywhere, `!`, `^` and `=` in a tag
/// name, and `~` at the start of a tag value.
pub(crate) fn escape(text: &str, part: Part) -> String {
    text.char_indices()
        .fold(String::with_capacity(text.len()), |mut out, (i, c)| {
            let forbidden = c.is_whitespace()
                || c == ';'
                || matches!((part, c), (Part::TagName, '!' | '^' | '='))
                || matches!((part, c, i), (Part::TagValue, '~', 0));
            if forbidden {
                for b in c.encode_utf8(&mut [0; 4]).bytes() {
                    write!(out, "%{b:02X}").expect("writing to a String never fails");
                }
            } else {
                out.push(c);
            }
            out
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000;

    fn parse(text: &str) -> Vec<Metric> {
        super::parse(text, NOW).collect()
    }

    #[test]
    fn parses_plain_line() {
        let [m] = parse("a.b.c 1.5 1600000000")
            .try_into()
            .expect("one metric");
        assert_eq!(m.path, "a.b.c");
        assert!(m.tags.is_empty());
        assert!((m.value - 1.5).abs() < f64::EPSILON);
        assert_eq!(m.timestamp, 1_600_000_000);
    }

    #[test]
    fn missing_or_negative_timestamp_means_now() {
        let metrics = parse("a 1\nb 2 -1\n");
        assert_eq!(
            metrics.iter().map(|m| m.timestamp).collect::<Vec<_>>(),
            [NOW, NOW]
        );
    }

    #[test]
    fn parses_tags_sorted() {
        let [m] = parse("cpu;host=a;dc=x 3 1").try_into().expect("one metric");
        assert_eq!(m.path, "cpu");
        assert_eq!(
            m.tags.iter().collect::<Vec<_>>(),
            [(&"dc".into(), &"x".into()), (&"host".into(), &"a".into())]
        );
        assert_eq!(line(&m), "cpu;dc=x;host=a 3 1\n");
        assert_eq!(series(&m), "cpu;dc=x;host=a");
    }

    #[test]
    fn skips_malformed_lines() {
        let metrics = parse(
            "\nonly-path\na notanumber 1\na 1 notatime\na 1 2 3\n;tag=x 1 1\na;bad 1 1\na NaN 1\ngood 1 1",
        );
        assert_eq!(
            metrics.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(),
            ["good"]
        );
    }

    #[test]
    fn line_round_trips() {
        let line = "a.b;k=v 0.25 42\n";
        let [m] = parse(line).try_into().expect("one metric");
        assert_eq!(super::line(&m), line);
    }

    #[test]
    fn whole_numbers_print_without_decimals() {
        let [m] = parse("a 10.0 1").try_into().expect("one metric");
        assert_eq!(line(&m), "a 10 1\n");
    }

    #[test]
    fn escape_encodes_only_what_graphite_forbids() {
        assert_eq!(escape("a-b_c.d~E9", Part::TagValue), "a-b_c.d~E9");
        assert_eq!(escape("a;b=c", Part::TagName), "a%3Bb%3Dc");
        assert_eq!(escape("/a b=c", Part::TagValue), "/a%20b=c");
        assert_eq!(escape("~a~", Part::TagValue), "%7Ea~");
        assert_eq!(escape("a.b:c/d", Part::Path), "a.b:c/d");
    }
}

//! Graphite plaintext: `<path>[;tag=value...] <value> [<timestamp>]`, one metric
//! per line. Also the series names carbon-clickhouse and the exporter key on.

use std::{collections::BTreeMap, fmt::Write, sync::Arc};

use crate::metric::Metric;

/// The series name with its tags, as graphite and carbon-clickhouse expect:
/// `path;key=value;key=value`. Tags are stored as they arrived, so anything
/// graphite's syntax can't hold is percent-encoded here: see [`escape_into`].
pub(crate) fn series(metric: &Metric) -> String {
    let mut out = String::with_capacity(metric.path.len() + 32 * metric.tags.len());
    write_series(&mut out, metric);
    out
}

fn write_series(out: &mut String, metric: &Metric) {
    escape_into(out, &metric.path, Part::Path);
    for (key, value) in &metric.tags {
        out.push(';');
        escape_into(out, key, Part::TagName);
        out.push('=');
        escape_into(out, value, Part::TagValue);
    }
}

/// One graphite plaintext line, newline included: `path;key=value value timestamp`.
#[cfg(test)]
pub(crate) fn line(metric: &Metric) -> String {
    let mut out = String::new();
    write_line(&mut out, metric);
    out
}

/// Append one graphite plaintext line to `out`, newline included:
/// `path;key=value value timestamp`.
pub(crate) fn write_line(out: &mut String, metric: &Metric) {
    write_series(out, metric);
    writeln!(out, " {} {}", metric.value, metric.timestamp)
        .expect("writing to a String never fails");
}

/// Graphite plaintext for a batch: one line per metric.
pub(crate) fn lines(batch: &[Arc<Metric>]) -> String {
    let mut out = String::with_capacity(batch.len() * 64);
    for metric in batch {
        write_line(&mut out, metric);
    }
    out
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

#[cfg(test)]
pub(crate) fn escape(text: &str, part: Part) -> String {
    let mut out = String::with_capacity(text.len());
    escape_into(&mut out, text, part);
    out
}

/// Append `text` to `out`, percent-encoding only what graphite's syntax
/// forbids, so valid graphite passes through unchanged: whitespace and `;`
/// anywhere, `!`, `^` and `=` in a tag name, and `~` at the start of a tag
/// value. Text with nothing to encode, the usual case, is copied as it is.
fn escape_into(out: &mut String, text: &str, part: Part) {
    let forbidden = |i: usize, c: char| {
        c.is_whitespace()
            || c == ';'
            || matches!((part, c), (Part::TagName, '!' | '^' | '='))
            || matches!((part, c, i), (Part::TagValue, '~', 0))
    };
    if !text.char_indices().any(|(i, c)| forbidden(i, c)) {
        out.push_str(text);
        return;
    }
    for (i, c) in text.char_indices() {
        if forbidden(i, c) {
            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                write!(out, "%{b:02X}").expect("writing to a String never fails");
            }
        } else {
            out.push(c);
        }
    }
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

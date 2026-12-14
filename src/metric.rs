//! The metric every receiver produces and every uploader consumes.

use std::{
    collections::BTreeMap,
    fmt::{self, Write},
    time::{SystemTime, UNIX_EPOCH},
};

/// One sample of one series. Tags are kept sorted so the graphite form is stable.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Metric {
    pub(crate) path: String,
    pub(crate) tags: BTreeMap<String, String>,
    pub(crate) value: f64,
    pub(crate) timestamp: u64,
}

impl Metric {
    /// The series name with its tags, as graphite and carbon-clickhouse expect:
    /// `path;key=value;key=value`.
    pub(crate) fn series(&self) -> String {
        self.tags
            .iter()
            .fold(self.path.clone(), |series, (key, value)| {
                series + ";" + key + "=" + value
            })
    }
}

/// The graphite plaintext line, newline included.
impl fmt::Display for Metric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.path)?;
        self.tags
            .iter()
            .try_for_each(|(key, value)| write!(f, ";{key}={value}"))?;
        writeln!(f, " {} {}", self.value, self.timestamp)
    }
}

/// Seconds since the epoch, the unit graphite timestamps use.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is set before 1970")
        .as_secs()
}

/// Parse graphite plaintext: one metric per line, `<path>[;tag=value...] <value> [<timestamp>]`.
///
/// Lines that don't parse are skipped. A missing timestamp, or `-1`, means `now`.
pub(crate) fn parse_graphite(text: &str, now: u64) -> impl Iterator<Item = Metric> + '_ {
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

/// Percent-encode everything outside RFC 3986's unreserved set, as the Go version
/// did, so a tag from another format can't break graphite's `;` and `=` syntax.
pub(crate) fn escape(text: &str) -> String {
    text.bytes()
        .fold(String::with_capacity(text.len()), |mut out, byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                out.push(char::from(byte));
            } else {
                write!(out, "%{byte:02X}").expect("writing to a String never fails");
            }
            out
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000;

    fn parse(text: &str) -> Vec<Metric> {
        parse_graphite(text, NOW).collect()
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
        assert_eq!(m.to_string(), "cpu;dc=x;host=a 3 1\n");
        assert_eq!(m.series(), "cpu;dc=x;host=a");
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
    fn display_round_trips() {
        let line = "a.b;k=v 0.25 42\n";
        let [m] = parse(line).try_into().expect("one metric");
        assert_eq!(m.to_string(), line);
    }

    #[test]
    fn whole_numbers_print_without_decimals() {
        let [m] = parse("a 10.0 1").try_into().expect("one metric");
        assert_eq!(m.to_string(), "a 10 1\n");
    }

    #[test]
    fn escape_keeps_unreserved() {
        assert_eq!(escape("a-b_c.d~E9"), "a-b_c.d~E9");
        assert_eq!(escape("a;b=c"), "a%3Bb%3Dc");
    }
}

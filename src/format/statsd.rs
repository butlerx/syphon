//! StatsD lines, with DogStatsD tags: `name:value[:value...]|type[|@rate][|#tag:value,...]`.
//!
//! Values stay as text: what they mean depends on the type, and sets count
//! distinct strings. The receiver aggregates them.

use std::collections::BTreeMap;

use crate::format::graphite::escape;

pub(crate) type Tags = BTreeMap<String, String>;

/// One series: a name and its tags.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key {
    pub(crate) name: String,
    pub(crate) tags: Tags,
}

/// The StatsD type: `c`, `g`, `ms`/`h`/`d` or `s`.
#[derive(Debug, PartialEq)]
pub(crate) enum Kind {
    Counter,
    Gauge { delta: bool },
    Timer,
    Set,
}

/// One parsed line: a series, its type, its raw values and sample rate.
#[derive(Debug, PartialEq)]
pub(crate) struct Sample<'a> {
    pub(crate) key: Key,
    pub(crate) kind: Kind,
    pub(crate) values: Vec<&'a str>,
    pub(crate) rate: f64,
}

/// Parse one line, or `None` if it's malformed.
pub(crate) fn parse(line: &str) -> Option<Sample<'_>> {
    let mut fields = line.trim().split('|');
    let (name, values) = fields.next()?.split_once(':')?;
    if name.is_empty() {
        return None;
    }
    let values: Vec<&str> = values.split(':').collect();
    let kind = match fields.next()? {
        "c" => Kind::Counter,
        "g" => Kind::Gauge {
            delta: values.iter().any(|v| v.starts_with(['+', '-'])),
        },
        "ms" | "h" | "d" => Kind::Timer,
        "s" => Kind::Set,
        _ => return None,
    };
    let (rate, tags) = fields.try_fold((1.0, Tags::new()), |(rate, tags), field| {
        if let Some(r) = field.strip_prefix('@') {
            let r: f64 = r.parse().ok().filter(|r| *r > 0.0 && *r <= 1.0)?;
            Some((r, tags))
        } else if let Some(list) = field.strip_prefix('#') {
            Some((
                rate,
                list.split(',').filter(|t| !t.is_empty()).map(tag).collect(),
            ))
        } else {
            // Unknown extensions (DogStatsD's `c:` container ID, `T` timestamp) are ignored.
            Some((rate, tags))
        }
    })?;
    Some(Sample {
        key: Key {
            name: name.to_owned(),
            tags,
        },
        kind,
        values,
        rate,
    })
}

/// A DogStatsD tag: `key:value`, or a bare `key` which becomes `key=true`.
fn tag(raw: &str) -> (String, String) {
    raw.split_once(':').map_or_else(
        || (escape(raw), "true".to_owned()),
        |(k, v)| (escape(k), escape(v)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dogstatsd_lines() {
        let sample = parse("api.hits:2|c|@0.5|#env:prod,canary").expect("parses");
        assert_eq!(sample.kind, Kind::Counter);
        assert!((sample.rate - 0.5).abs() < f64::EPSILON);
        assert_eq!(
            sample.key.tags,
            Tags::from([
                ("canary".into(), "true".into()),
                ("env".into(), "prod".into())
            ])
        );
        for bad in [
            "",
            "nocolon|c",
            ":1|c",
            "a:1",
            "a:1|x",
            "a:1|c|@0",
            "a:1|c|@2",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }
}

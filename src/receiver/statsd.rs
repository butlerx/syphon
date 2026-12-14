//! StatsD over UDP, with DogStatsD tags, aggregated per flush interval.
//!
//! Lines are `name:value[:value...]|type[|@rate][|#tag:value,...]`. Each interval:
//!
//! - counters (`c`): `name`, the sum this interval, scaled up by the sample rate
//! - gauges (`g`): `name`, the last value; `+n`/`-n` adjust it. Gauges are
//!   resent every interval, like statsd's default.
//! - timers, histograms, distributions (`ms`, `h`, `d`): `name.count`, `.sum`,
//!   `.mean`, `.lower`, `.upper`, `.median` and `.p<N>` for each percentile
//! - sets (`s`): `name`, the number of distinct values this interval

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::Duration,
};

use num_traits::ToPrimitive;
use tokio::net::UdpSocket;
use tokio_util::sync::CancellationToken;

use super::{Publisher, receiver_error};
use crate::{
    Error,
    config::StatsdReceiver,
    format::graphite::escape,
    metric::{self, Metric},
};

const MAX_DATAGRAM: usize = 65_535;

type Tags = BTreeMap<String, String>;

/// One series: a name and its tags.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    name: String,
    tags: Tags,
}

#[derive(Debug, PartialEq)]
enum Kind {
    Counter,
    Gauge { delta: bool },
    Timer,
    Set,
}

#[derive(Debug, PartialEq)]
struct Sample<'a> {
    key: Key,
    kind: Kind,
    values: Vec<&'a str>,
    rate: f64,
}

pub(super) async fn serve(
    config: StatsdReceiver,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let socket = UdpSocket::bind(&config.listen)
        .await
        .map_err(receiver_error("statsd", &config.listen))?;
    tracing::info!(receiver = "statsd", listen = %config.listen, "receiver listening");
    let mut aggregate = Aggregate::default();
    let mut flush = tokio::time::interval(config.interval.max(Duration::from_millis(100)));
    flush.tick().await;
    let mut buf = vec![0; MAX_DATAGRAM];
    loop {
        tokio::select! {
            () = shutdown.cancelled() => {
                publisher.publish(aggregate.flush(&config.percentiles, metric::now()));
                return Ok(());
            }
            _ = flush.tick() => publisher.publish(aggregate.flush(&config.percentiles, metric::now())),
            received = socket.recv_from(&mut buf) => match received {
                Ok((len, _)) => String::from_utf8_lossy(&buf[..len])
                    .lines()
                    .filter_map(parse)
                    .for_each(|sample| aggregate.add(sample)),
                Err(err) => tracing::warn!(receiver = "statsd", listen = %config.listen, error = %err, "receive failed"),
            },
        }
    }
}

/// Parse one line, or `None` if it's malformed.
fn parse(line: &str) -> Option<Sample<'_>> {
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

#[derive(Default)]
struct Aggregate {
    counters: HashMap<Key, f64>,
    gauges: HashMap<Key, f64>,
    timers: HashMap<Key, (Vec<f64>, f64)>,
    sets: HashMap<Key, HashSet<String>>,
}

impl Aggregate {
    fn add(&mut self, sample: Sample<'_>) {
        let Sample {
            key,
            kind,
            values,
            rate,
        } = sample;
        let numbers = || {
            values
                .iter()
                .filter_map(|v| v.parse::<f64>().ok().filter(|v| v.is_finite()))
        };
        match kind {
            Kind::Counter => {
                *self.counters.entry(key).or_default() += numbers().sum::<f64>() / rate;
            }
            Kind::Gauge { delta } => {
                let mut numbers = numbers().peekable();
                if numbers.peek().is_some() {
                    let gauge = self.gauges.entry(key).or_default();
                    *gauge = numbers.fold(*gauge, |g, v| if delta { g + v } else { v });
                }
            }
            Kind::Timer => {
                let (samples, count) = self.timers.entry(key).or_default();
                let before = samples.len();
                samples.extend(numbers());
                *count += (samples.len() - before).to_f64().unwrap_or_default() / rate;
            }
            Kind::Set => self
                .sets
                .entry(key)
                .or_default()
                .extend(values.iter().map(|v| (*v).to_owned())),
        }
    }

    /// Everything aggregated this interval. Counters, timers and sets reset;
    /// gauges keep their value.
    fn flush(&mut self, percentiles: &[f64], now: u64) -> Vec<Metric> {
        let metric = |key: &Key, suffix: &str, value: f64| Metric {
            path: format!("{}{suffix}", key.name),
            tags: key.tags.clone(),
            value,
            timestamp: now,
        };
        let counters = self.counters.drain().map(|(k, v)| metric(&k, "", v));
        let gauges = self.gauges.iter().map(|(k, v)| metric(k, "", *v));
        let sets = self
            .sets
            .drain()
            .map(|(k, v)| metric(&k, "", v.len().to_f64().unwrap_or_default()));
        let timers = self.timers.drain().flat_map(|(k, (mut samples, count))| {
            samples.sort_by(f64::total_cmp);
            let sum: f64 = samples.iter().sum();
            let n = samples.len().to_f64().unwrap_or_default();
            let stats = [
                (".count", Some(count)),
                (".sum", Some(sum)),
                (".mean", (n > 0.0).then(|| sum / n)),
                (".lower", samples.first().copied()),
                (".upper", samples.last().copied()),
                (".median", rank(&samples, 50.0)),
            ];
            let pcts = percentiles.iter().map(|p| {
                (
                    format!(".p{}", p.to_string().replace('.', "_")),
                    rank(&samples, *p),
                )
            });
            stats
                .into_iter()
                .map(|(s, v)| (s.to_owned(), v))
                .chain(pcts)
                .filter_map(|(suffix, v)| Some(metric(&k, &suffix, v?)))
                .collect::<Vec<_>>()
        });
        counters.chain(gauges).chain(sets).chain(timers).collect()
    }
}

/// Nearest-rank percentile of sorted samples.
fn rank(sorted: &[f64], percentile: f64) -> Option<f64> {
    let n = sorted.len().to_f64()?;
    let index = (percentile / 100.0 * n)
        .ceil()
        .to_usize()?
        .saturating_sub(1);
    sorted.get(index.min(sorted.len().checked_sub(1)?)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flushed(lines: &[&str]) -> Vec<String> {
        let mut aggregate = Aggregate::default();
        lines
            .iter()
            .filter_map(|l| parse(l))
            .for_each(|s| aggregate.add(s));
        let mut out: Vec<_> = aggregate
            .flush(&[90.0, 99.9], 7)
            .iter()
            .map(crate::format::graphite::line)
            .collect();
        out.sort();
        out
    }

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

    #[test]
    fn aggregates_counters_gauges_and_sets() {
        assert_eq!(
            flushed(&[
                "hits:1|c",
                "hits:2|c|@0.5",
                "temp:20|g",
                "temp:+5|g",
                "users:a|s",
                "users:b|s",
                "users:a|s",
                "hits:1|c|#env:dev",
                "junk",
            ]),
            [
                "hits 5 7\n",
                "hits;env=dev 1 7\n",
                "temp 25 7\n",
                "users 2 7\n",
            ]
        );
    }

    #[test]
    fn summarises_timers() {
        let lines: Vec<String> = (1..=10).map(|i| format!("rpc:{i}|ms")).collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        assert_eq!(
            flushed(&lines),
            [
                "rpc.count 10 7\n",
                "rpc.lower 1 7\n",
                "rpc.mean 5.5 7\n",
                "rpc.median 5 7\n",
                "rpc.p90 9 7\n",
                "rpc.p99_9 10 7\n",
                "rpc.sum 55 7\n",
                "rpc.upper 10 7\n",
            ]
        );
    }

    #[test]
    fn gauges_persist_and_counters_reset() {
        let mut aggregate = Aggregate::default();
        ["g:3|g", "c:1|c"]
            .iter()
            .filter_map(|l| parse(l))
            .for_each(|s| aggregate.add(s));
        assert_eq!(aggregate.flush(&[], 1).len(), 2);
        let second: Vec<_> = aggregate
            .flush(&[], 2)
            .iter()
            .map(crate::format::graphite::line)
            .collect();
        assert_eq!(second, ["g 3 2\n"]);
    }
}

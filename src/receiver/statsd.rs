//! StatsD over UDP, with DogStatsD tags, aggregated per flush interval. The line
//! syntax is in [`crate::format::statsd`]. Each interval:
//!
//! - counters (`c`): `name`, the sum this interval, scaled up by the sample rate
//! - gauges (`g`): `name`, the last value; `+n`/`-n` adjust it. Gauges are
//!   resent every interval, like statsd's default.
//! - timers, histograms, distributions (`ms`, `h`, `d`): `name.count`, `.sum`,
//!   `.mean`, `.lower`, `.upper`, `.median` and `.p<N>` for each percentile
//! - sets (`s`): `name`, the number of distinct values this interval

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use num_traits::ToPrimitive;
use tokio::net::UdpSocket;
use tokio_util::sync::CancellationToken;

use super::{Publisher, receiver_error};
use crate::{
    Error,
    config::StatsdReceiver,
    format::statsd::{Key, Kind, Sample, parse},
    metric::{self, Metric},
};

const MAX_DATAGRAM: usize = 65_535;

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
    /// gauges keep their value. Everything is a gauge: counters, timers and sets
    /// restart each interval, so none is a cumulative counter.
    fn flush(&mut self, percentiles: &[f64], now: u64) -> Vec<Metric> {
        let metric = |key: &Key, suffix: &str, value: f64| Metric {
            path: format!("{}{suffix}", key.name),
            tags: key.tags.clone(),
            value,
            timestamp: now,
            kind: metric::Kind::Gauge,
            description: None,
            unit: None,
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

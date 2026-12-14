//! Syphon's own throughput counters, reported as graphite metrics.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::metric::Metric;

/// A counter that a receiver or uploader bumps on its hot path.
#[derive(Clone, Debug, Default)]
pub(crate) struct Counter(Arc<AtomicU64>);

impl Counter {
    pub(crate) fn add(&self, n: u64) {
        self.0.fetch_add(n, Ordering::Relaxed);
    }

    pub(crate) fn inc(&self) {
        self.add(1);
    }

    /// The count since the last report, resetting it to zero.
    fn take(&self) -> u64 {
        self.0.swap(0, Ordering::Relaxed)
    }
}

/// Every counter, by name. Names are registered once at start-up.
#[derive(Debug, Default)]
pub(crate) struct Stats {
    counters: Mutex<BTreeMap<String, Counter>>,
}

impl Stats {
    /// The counter for `name`, created on first use. Same name, same counter.
    pub(crate) fn counter(&self, name: impl Into<String>) -> Counter {
        self.counters
            .lock()
            .expect("stats lock is never held across a panic")
            .entry(name.into())
            .or_default()
            .clone()
    }

    /// One metric per counter: the count since the last report, under `prefix`.
    pub(crate) fn report(&self, prefix: &str, timestamp: u64) -> Vec<Metric> {
        self.counters
            .lock()
            .expect("stats lock is never held across a panic")
            .iter()
            .map(|(name, counter)| Metric {
                path: format!("{prefix}.{name}"),
                tags: BTreeMap::new(),
                // f64 is exact for u32; four billion per interval is plenty.
                value: f64::from(u32::try_from(counter.take()).unwrap_or(u32::MAX)),
                timestamp,
            })
            .collect()
    }
}

/// `prefix` with `{host}` replaced by this machine's hostname, dots made underscores
/// so the hostname stays one graphite path segment.
pub(crate) fn expand_prefix(prefix: &str) -> String {
    if !prefix.contains("{host}") {
        return prefix.to_owned();
    }
    let host = gethostname::gethostname()
        .to_string_lossy()
        .replace('.', "_");
    prefix.replace("{host}", &host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_resets_counters() {
        let stats = Stats::default();
        let received = stats.counter("receiver.tcp.received");
        received.add(3);
        stats.counter("receiver.tcp.received").inc();

        let [m] = stats
            .report("syphon.test", 7)
            .try_into()
            .expect("one counter");
        assert_eq!(m.path, "syphon.test.receiver.tcp.received");
        assert!((m.value - 4.0).abs() < f64::EPSILON);
        assert_eq!(m.timestamp, 7);

        let [m] = stats
            .report("syphon.test", 8)
            .try_into()
            .expect("one counter");
        assert!(m.value.abs() < f64::EPSILON);
    }

    #[test]
    fn prefix_without_host_is_unchanged() {
        assert_eq!(expand_prefix("a.b"), "a.b");
        assert!(!expand_prefix("a.{host}").contains("{host}"));
    }
}

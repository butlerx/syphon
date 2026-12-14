//! Syphon's own metrics, recorded through the `metrics` crate and reported as
//! syphon metrics, so any uploader can send them in any format.
//!
//! Names and attributes follow the OpenTelemetry semantic conventions: dotted
//! `syphon.*` names, `otel.component.type` (`tcp`, `otlp`, ...) and
//! `otel.component.name` (`tcp.0`) for the component, `error.type` for why a
//! data point failed or was dropped, and `host.name` on every series. Counters
//! are cumulative from start-up. Histograms report Prometheus-style `_bucket`
//! series with an `le` tag, plus `_sum` and `_count`. Prometheus and OpenMetrics
//! output write the dots as underscores.
//!
//! Each [`crate::run`] has its own [`Telemetry`] recorder rather than a global
//! one, so pipelines in one process (and applications embedding syphon with
//! their own recorder) don't share counters.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, atomic::Ordering},
};

use metrics::{
    Counter, Gauge, Histogram, Key, KeyName, Label, Level, Metadata, Recorder, SharedString, Unit,
};
use metrics_util::registry::{AtomicStorage, Registry};
use num_traits::ToPrimitive;

use crate::metric::{Kind, Metric};

/// Data points a receiver accepted. Attributes: `otel.component.type`.
pub(crate) const RECEIVED: &str = "syphon.receiver.data_point.received";
/// Data points an uploader tried to send: with `error.type` (`timeout` or
/// `send`) when every attempt failed.
pub(crate) const EXPORTED: &str = "syphon.uploader.data_point.exported";
/// Data points an uploader dropped before sending: `error.type` is `lagged`
/// (it fell behind the receivers) or `queue_full` (its buffer overflowed).
pub(crate) const DROPPED: &str = "syphon.uploader.data_point.dropped";
/// Batches sent again after a failed attempt.
pub(crate) const RETRIES: &str = "syphon.uploader.retries";
/// Data points queued in an uploader, waiting to be sent.
pub(crate) const QUEUE_SIZE: &str = "syphon.uploader.queue.size";
/// The most data points an uploader queues: its `buffer`.
pub(crate) const QUEUE_CAPACITY: &str = "syphon.uploader.queue.capacity";
/// Seconds to send one batch, retries included.
pub(crate) const SEND_DURATION: &str = "syphon.uploader.send.duration";

/// Upper bounds, in seconds, for duration histograms: OpenTelemetry's
/// boundaries for `http.server.request.duration`.
const DURATION_BUCKETS: [f64; 14] = [
    0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
];

/// Every metric's description, given to the recorder as `describe_*` calls.
const DESCRIPTIONS: [(&str, &str); 7] = [
    (RECEIVED, "Data points a receiver accepted."),
    (
        EXPORTED,
        "Data points an uploader sent; with error.type, ones it failed to send after every retry.",
    ),
    (
        DROPPED,
        "Data points an uploader dropped before sending, because it fell behind or its queue was full.",
    ),
    (
        RETRIES,
        "Batches an uploader sent again after a failed attempt.",
    ),
    (
        QUEUE_SIZE,
        "Data points queued in an uploader, waiting to be sent.",
    ),
    (QUEUE_CAPACITY, "The most data points an uploader queues."),
    (
        SEND_DURATION,
        "Seconds an uploader took to send one batch, retries included.",
    ),
];

static METADATA: Metadata<'static> = Metadata::new(module_path!(), Level::INFO, None);

/// A `metrics` recorder that reports as syphon metrics.
pub(crate) struct Telemetry {
    registry: Registry<Key, AtomicStorage>,
    /// Every histogram observation so far. The registry's buckets only hold the
    /// samples since the last report.
    histograms: Mutex<HashMap<Key, Distribution>>,
    /// Descriptions by metric name, from `describe_*`.
    descriptions: Mutex<HashMap<String, Arc<str>>>,
    host: String,
}

/// A histogram's observations, counted per `DURATION_BUCKETS` bound, the last
/// slot being `+Inf`.
#[derive(Default)]
struct Distribution {
    buckets: [u64; DURATION_BUCKETS.len() + 1],
    sum: f64,
    count: u64,
}

impl Distribution {
    fn record(&mut self, value: f64) {
        let slot = DURATION_BUCKETS
            .iter()
            .position(|bound| value <= *bound)
            .unwrap_or(DURATION_BUCKETS.len());
        self.buckets[slot] += 1;
        self.sum += value;
        self.count += 1;
    }
}

impl Telemetry {
    pub(crate) fn new() -> Self {
        Self::with_host(gethostname::gethostname().to_string_lossy().into_owned())
    }

    fn with_host(host: String) -> Self {
        let telemetry = Self {
            registry: Registry::atomic(),
            histograms: Mutex::default(),
            descriptions: Mutex::default(),
            host,
        };
        for (name, description) in DESCRIPTIONS {
            telemetry.describe_counter(name.into(), None, description.into());
        }
        telemetry
    }

    pub(crate) fn counter(&self, name: &'static str, labels: &[(&'static str, &str)]) -> Counter {
        self.register_counter(&key(name, labels), &METADATA)
    }

    pub(crate) fn gauge(&self, name: &'static str, labels: &[(&'static str, &str)]) -> Gauge {
        self.register_gauge(&key(name, labels), &METADATA)
    }

    pub(crate) fn histogram(
        &self,
        name: &'static str,
        labels: &[(&'static str, &str)],
    ) -> Histogram {
        self.register_histogram(&key(name, labels), &METADATA)
    }

    /// Every series' current value, stamped `timestamp`.
    pub(crate) fn report(&self, timestamp: u64) -> Vec<Metric> {
        let mut out = Vec::new();
        let descriptions = self
            .descriptions
            .lock()
            .expect("telemetry lock is never held across a panic");
        let metric = |key: &Key, suffix: &str, tags, value, kind| Metric {
            path: format!("{}{suffix}", key.name()),
            tags,
            value,
            timestamp,
            kind,
            description: descriptions.get(key.name()).cloned(),
        };
        self.registry.visit_counters(|key, counter| {
            let value = counter.load(Ordering::Relaxed).to_f64().unwrap_or(f64::MAX);
            out.push(metric(key, "", self.tags(key), value, Kind::Counter));
        });
        self.registry.visit_gauges(|key, gauge| {
            let value = f64::from_bits(gauge.load(Ordering::Relaxed));
            out.push(metric(key, "", self.tags(key), value, Kind::Gauge));
        });
        let mut histograms = self
            .histograms
            .lock()
            .expect("telemetry lock is never held across a panic");
        self.registry.visit_histograms(|key, bucket| {
            let distribution = histograms.entry(key.clone()).or_default();
            bucket.clear_with(|samples| samples.iter().for_each(|v| distribution.record(*v)));
        });
        for (key, distribution) in histograms.iter() {
            let tags = self.tags(key);
            let mut cumulative = 0;
            for (slot, count) in distribution.buckets.iter().enumerate() {
                cumulative += count;
                let le = DURATION_BUCKETS
                    .get(slot)
                    .map_or_else(|| "+Inf".to_owned(), ToString::to_string);
                let mut tags = tags.clone();
                tags.insert("le".to_owned(), le);
                let count = cumulative.to_f64().unwrap_or(f64::MAX);
                out.push(metric(key, "_bucket", tags, count, Kind::Histogram));
            }
            let sum = distribution.sum;
            out.push(metric(key, "_sum", tags.clone(), sum, Kind::Histogram));
            let count = distribution.count.to_f64().unwrap_or(f64::MAX);
            out.push(metric(key, "_count", tags, count, Kind::Histogram));
        }
        out
    }

    /// The key's labels, plus `host.name`.
    fn tags(&self, key: &Key) -> BTreeMap<String, String> {
        key.labels()
            .map(|label| (label.key().to_owned(), label.value().to_owned()))
            .chain([("host.name".to_owned(), self.host.clone())])
            .collect()
    }
}

fn key(name: &'static str, labels: &[(&'static str, &str)]) -> Key {
    Key::from_parts(
        name,
        labels
            .iter()
            .map(|(k, v)| Label::new(*k, (*v).to_owned()))
            .collect::<Vec<_>>(),
    )
}

/// Descriptions are kept, whatever the kind; units aren't, as syphon metrics
/// have none.
impl Recorder for Telemetry {
    fn describe_counter(&self, key: KeyName, _: Option<Unit>, description: SharedString) {
        self.descriptions
            .lock()
            .expect("telemetry lock is never held across a panic")
            .insert(key.as_str().to_owned(), Arc::from(description.as_ref()));
    }

    fn describe_gauge(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.describe_counter(key, unit, description);
    }

    fn describe_histogram(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.describe_counter(key, unit, description);
    }

    fn register_counter(&self, key: &Key, _: &Metadata<'_>) -> Counter {
        Counter::from_arc(self.registry.get_or_create_counter(key, Arc::clone))
    }

    fn register_gauge(&self, key: &Key, _: &Metadata<'_>) -> Gauge {
        Gauge::from_arc(self.registry.get_or_create_gauge(key, Arc::clone))
    }

    fn register_histogram(&self, key: &Key, _: &Metadata<'_>) -> Histogram {
        Histogram::from_arc(self.registry.get_or_create_histogram(key, Arc::clone))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The reported value of `path` with tag `key=value`, if any.
    pub(crate) fn value(telemetry: &Telemetry, path: &str, tag: (&str, &str)) -> Option<f64> {
        telemetry
            .report(0)
            .into_iter()
            .find(|m| m.path == path && m.tags.get(tag.0).is_some_and(|v| v == tag.1))
            .map(|m| m.value)
    }

    fn telemetry() -> Telemetry {
        Telemetry::with_host("h".into())
    }

    #[test]
    fn counters_are_cumulative_and_tagged() {
        let telemetry = telemetry();
        let received = telemetry.counter(RECEIVED, &[("otel.component.type", "tcp")]);
        received.increment(3);
        telemetry
            .counter(RECEIVED, &[("otel.component.type", "tcp")])
            .increment(1);

        let [m] = telemetry.report(7).try_into().expect("one counter");
        assert_eq!(m.path, RECEIVED);
        assert_eq!(
            m.tags,
            BTreeMap::from([
                ("host.name".into(), "h".into()),
                ("otel.component.type".into(), "tcp".into()),
            ])
        );
        assert_eq!((m.value, m.timestamp), (4.0, 7));
        assert_eq!(
            value(&telemetry, RECEIVED, ("otel.component.type", "tcp")),
            Some(4.0),
            "not reset by a report"
        );
    }

    #[test]
    fn gauges_report_their_last_value() {
        let telemetry = telemetry();
        let queue = telemetry.gauge(QUEUE_SIZE, &[("otel.component.name", "tcp.0")]);
        queue.set(5.0);
        queue.set(2.0);
        assert_eq!(
            value(&telemetry, QUEUE_SIZE, ("otel.component.name", "tcp.0")),
            Some(2.0)
        );
    }

    #[test]
    fn histograms_report_cumulative_buckets() {
        let telemetry = telemetry();
        let duration = telemetry.histogram(SEND_DURATION, &[]);
        duration.record(0.003);
        duration.record(0.2);
        let bucket = |le| value(&telemetry, &format!("{SEND_DURATION}_bucket"), ("le", le));
        assert_eq!(bucket("0.005"), Some(1.0));
        duration.record(20.0);
        assert_eq!(bucket("0.25"), Some(2.0), "kept across reports");
        assert_eq!(bucket("+Inf"), Some(3.0));
        assert_eq!(
            value(
                &telemetry,
                &format!("{SEND_DURATION}_count"),
                ("host.name", "h")
            ),
            Some(3.0)
        );
        let sum = value(
            &telemetry,
            &format!("{SEND_DURATION}_sum"),
            ("host.name", "h"),
        )
        .expect("sum");
        assert!((sum - 20.203).abs() < 1e-9, "{sum}");
    }

    #[test]
    fn series_carry_their_kind_and_description() {
        let telemetry = telemetry();
        telemetry.counter(RETRIES, &[]).increment(1);
        telemetry.gauge(QUEUE_SIZE, &[]).set(1.0);
        telemetry.histogram(SEND_DURATION, &[]).record(1.0);
        let report = telemetry.report(0);
        let find = |path: &str| {
            report
                .iter()
                .find(|m| m.path == path)
                .unwrap_or_else(|| panic!("no {path}"))
        };
        let retries = find(RETRIES);
        assert_eq!(retries.kind, Kind::Counter);
        assert_eq!(
            retries.description.as_deref(),
            Some("Batches an uploader sent again after a failed attempt.")
        );
        assert_eq!(find(QUEUE_SIZE).kind, Kind::Gauge);
        let count = find(&format!("{SEND_DURATION}_count"));
        assert_eq!(count.kind, Kind::Histogram);
        assert!(count.description.is_some());
    }
}

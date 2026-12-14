//! Wire formats: each one's syntax, parsed and rendered. Receivers and
//! uploaders keep only transport and behaviour, such as StatsD's aggregation.

pub(crate) mod graphite;
pub(crate) mod openmetrics;
pub(crate) mod otlp;
pub(crate) mod prometheus;
pub(crate) mod proto;
pub(crate) mod statsd;
pub(crate) mod unit;

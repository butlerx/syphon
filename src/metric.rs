//! The metric every receiver produces and every uploader consumes.

use std::{
    collections::BTreeMap,
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::format::graphite;

/// One sample of one series. Tags are kept sorted so the graphite form is stable.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Metric {
    pub(crate) path: String,
    pub(crate) tags: BTreeMap<String, String>,
    pub(crate) value: f64,
    pub(crate) timestamp: u64,
}

/// The graphite plaintext line, newline included: graphite is the pipeline's
/// common text form.
impl fmt::Display for Metric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        graphite::write_line(f, self)
    }
}

/// Seconds since the epoch, the unit graphite timestamps use.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is set before 1970")
        .as_secs()
}

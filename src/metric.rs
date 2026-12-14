//! The metric every receiver produces and every uploader consumes. Its graphite
//! form, the pipeline's common text form, is in [`crate::format::graphite`].

use std::{
    collections::BTreeMap,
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

/// Seconds since the epoch, the unit graphite timestamps use.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is set before 1970")
        .as_secs()
}

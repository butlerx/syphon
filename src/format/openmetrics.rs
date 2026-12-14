//! OpenMetrics and Prometheus text: parsed for the openmetrics receiver, rendered
//! for the exporter and push uploaders. The two differ only in content type,
//! timestamp unit and `# EOF`.

mod parse;
mod render;

pub(crate) use parse::parse;
pub(crate) use render::{Timestamps, exposition};

pub(crate) use crate::config::TextFormat as Format;

impl Format {
    /// The HTTP content type.
    pub(crate) fn content_type(self) -> &'static str {
        match self {
            Self::OpenMetrics => "application/openmetrics-text; version=1.0.0; charset=utf-8",
            Self::Prometheus => "text/plain; version=0.0.4; charset=utf-8",
        }
    }
}

//! OpenMetrics or Prometheus text posted to a URL, e.g. a Pushgateway group.

use std::{io, sync::Arc};

use reqwest::header::CONTENT_TYPE;

use super::Sink;
use crate::{
    format::openmetrics::{Format, Timestamps, exposition},
    metric::Metric,
};

pub(crate) struct Push {
    client: reqwest::Client,
    url: String,
    format: Format,
    timestamps: Timestamps,
}

impl Push {
    pub(crate) fn new(url: String, format: Format, timestamps: Timestamps) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(super::CONNECT_TIMEOUT)
            .timeout(super::REQUEST_TIMEOUT)
            .build()
            .expect("a client without TLS has nothing to fail on");
        Self {
            client,
            url,
            format,
            timestamps,
        }
    }
}

impl Sink for Push {
    async fn send(&mut self, batch: &[Arc<Metric>]) -> io::Result<()> {
        let body = exposition(
            batch.iter().map(AsRef::as_ref),
            self.format,
            self.timestamps,
        );
        let response = self
            .client
            .post(&self.url)
            .header(CONTENT_TYPE, self.format.content_type())
            .body(body)
            .send()
            .await
            .map_err(io::Error::other)?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let detail = response.text().await.unwrap_or_default();
        Err(io::Error::other(format!(
            "{} returned {status}: {}",
            self.url,
            detail.trim()
        )))
    }
}

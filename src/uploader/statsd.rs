//! StatsD over UDP via cadence: every metric is sent as a gauge, tags as DogStatsD tags.

use std::{io, net::UdpSocket, sync::Arc};

use cadence::{BufferedUdpMetricSink, Gauged, StatsdClient};

use super::Sink;
use crate::{Error, metric::Metric};

pub(crate) struct Statsd {
    client: StatsdClient,
}

impl Statsd {
    pub(crate) fn new(address: &str) -> Result<Self, Error> {
        let error = |source: io::Error| Error::StatsdAddress {
            address: address.to_owned(),
            source,
        };
        let socket = UdpSocket::bind("0.0.0.0:0").map_err(error)?;
        // Non-blocking, so a send never stalls the runtime; a full buffer is an error.
        socket.set_nonblocking(true).map_err(error)?;
        let sink = BufferedUdpMetricSink::from(address, socket)
            .map_err(|err| error(io::Error::other(err)))?;
        Ok(Self {
            client: StatsdClient::from_sink("", sink),
        })
    }
}

impl Sink for Statsd {
    /// cadence's sends are synchronous, and quick on a non-blocking socket.
    fn send(&mut self, batch: &[Arc<Metric>]) -> impl Future<Output = io::Result<()>> + Send {
        let sent = batch.iter().try_for_each(|m| {
            m.tags
                .iter()
                .fold(
                    self.client.gauge_with_tags(&m.path, m.value),
                    |builder, (k, v)| builder.with_tag(k, v),
                )
                .try_send()
                .map(drop)
        });
        let flushed = sent.and_then(|()| self.client.flush());
        std::future::ready(flushed.map_err(io::Error::other))
    }
}

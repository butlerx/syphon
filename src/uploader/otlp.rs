//! OTLP/gRPC to an OpenTelemetry Collector: one `Export` call per batch.

use std::{io, sync::Arc};

use opentelemetry_proto::tonic::collector::metrics::v1::metrics_service_client::MetricsServiceClient;
use tonic::transport::{Channel, Endpoint};

use super::Sink;
use crate::{Error, format::otlp, metric::Metric};

pub(crate) struct Otlp {
    client: MetricsServiceClient<Channel>,
}

impl Otlp {
    /// The channel connects lazily and reconnects by itself.
    pub(crate) fn new(endpoint: &str) -> Result<Self, Error> {
        let channel = Endpoint::from_shared(endpoint.to_owned())
            .map_err(|source| Error::GrpcAddress {
                address: endpoint.to_owned(),
                source,
            })?
            .connect_timeout(super::CONNECT_TIMEOUT)
            .timeout(super::REQUEST_TIMEOUT)
            .connect_lazy();
        Ok(Self {
            client: MetricsServiceClient::new(channel),
        })
    }
}

impl Sink for Otlp {
    async fn send(&mut self, batch: &[Arc<Metric>]) -> io::Result<()> {
        let request = otlp::to_request(batch.iter().map(AsRef::as_ref));
        let response = self
            .client
            .export(request)
            .await
            .map_err(io::Error::other)?
            .into_inner();
        match response.partial_success {
            Some(partial) if partial.rejected_data_points > 0 => Err(io::Error::other(format!(
                "collector rejected {} data points: {}",
                partial.rejected_data_points, partial.error_message
            ))),
            _ => Ok(()),
        }
    }
}

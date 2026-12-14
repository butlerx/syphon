//! carbon-clickhouse's gRPC API: one `Carbon.Store` call per batch.

use std::{io, sync::Arc};

use tonic::{
    client::Grpc as Client,
    codegen::http::uri::PathAndQuery,
    transport::{Channel, Endpoint},
};
use tonic_prost::ProstCodec;

use super::Sink;
use crate::{
    Error,
    format::proto::carbon::{self, Empty, Payload, Point},
    metric::Metric,
};

pub(crate) struct Grpc {
    client: Client<Channel>,
}

impl Grpc {
    /// The channel connects lazily and reconnects by itself.
    pub(crate) fn new(address: &str) -> Result<Self, Error> {
        let channel = Endpoint::from_shared(format!("http://{address}"))
            .map_err(|source| Error::GrpcAddress {
                address: address.to_owned(),
                source,
            })?
            .connect_timeout(super::CONNECT_TIMEOUT)
            .timeout(super::REQUEST_TIMEOUT)
            .connect_lazy();
        Ok(Self {
            client: Client::new(channel),
        })
    }
}

impl Sink for Grpc {
    async fn send(&mut self, batch: &[Arc<Metric>]) -> io::Result<()> {
        let payload = Payload {
            metrics: batch.iter().map(|m| point(m)).collect(),
        };
        self.client.ready().await.map_err(io::Error::other)?;
        self.client
            .unary::<_, Empty, _>(
                tonic::Request::new(payload),
                PathAndQuery::from_static(carbon::STORE),
                ProstCodec::default(),
            )
            .await
            .map_err(io::Error::other)?;
        Ok(())
    }
}

/// Carbon timestamps are u32 seconds, which last until 2106.
fn point(metric: &Metric) -> carbon::Metric {
    carbon::Metric {
        metric: metric.series(),
        points: vec![Point {
            timestamp: u32::try_from(metric.timestamp).unwrap_or(u32::MAX),
            value: metric.value,
        }],
    }
}

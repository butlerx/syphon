//! OTLP metrics over gRPC (`opentelemetry.proto.collector.metrics.v1.MetricsService`)
//! and HTTP (`POST /v1/metrics`, protobuf, optionally gzip or deflate).

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
    routing::post,
};
use opentelemetry_proto::tonic::collector::metrics::v1::{
    ExportMetricsServiceRequest, ExportMetricsServiceResponse,
    metrics_service_server::{MetricsService, MetricsServiceServer},
};
use prost::Message;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tonic::{codec::CompressionEncoding, transport::Server};

use super::{Publisher, receiver_error, rejection::Rejection};
use crate::{Error, format::otlp, metric};

const PROTOBUF: &str = "application/x-protobuf";

pub(super) async fn serve_grpc(
    listen: String,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let listener = TcpListener::bind(&listen)
        .await
        .map_err(receiver_error("otlp grpc", &listen))?;
    tracing::info!(receiver = "otlp grpc", %listen, "receiver listening");
    let service =
        MetricsServiceServer::new(Grpc(publisher)).accept_compressed(CompressionEncoding::Gzip);
    Server::builder()
        .add_service(service)
        .serve_with_incoming_shutdown(
            tokio_stream::wrappers::TcpListenerStream::new(listener),
            shutdown.cancelled_owned(),
        )
        .await
        .map_err(|err| receiver_error("otlp grpc", &listen)(std::io::Error::other(err)))
}

struct Grpc(Publisher);

#[tonic::async_trait]
impl MetricsService for Grpc {
    async fn export(
        &self,
        request: tonic::Request<ExportMetricsServiceRequest>,
    ) -> Result<tonic::Response<ExportMetricsServiceResponse>, tonic::Status> {
        self.0
            .publish(otlp::from_request(request.into_inner(), metric::now()))
            .await;
        Ok(tonic::Response::new(ExportMetricsServiceResponse::default()))
    }
}

pub(super) async fn serve_http(
    listen: String,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let listener = TcpListener::bind(&listen)
        .await
        .map_err(receiver_error("otlp http", &listen))?;
    tracing::info!(receiver = "otlp http", %listen, "receiver listening");
    let app = Router::new()
        .route("/v1/metrics", post(export))
        .with_state(publisher);
    crate::http::serve(listener, app, shutdown)
        .await
        .map_err(receiver_error("otlp http", &listen))
}

async fn export(
    State(publisher): State<Publisher>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Rejection> {
    let protobuf = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with(PROTOBUF));
    if !protobuf {
        return Err(Rejection::UnsupportedMediaType);
    }
    // RequestDecompressionLayer has already decoded gzip and deflate bodies.
    let request = ExportMetricsServiceRequest::decode(body)?;
    publisher
        .publish(otlp::from_request(request, metric::now()))
        .await;
    Ok((
        [(header::CONTENT_TYPE, PROTOBUF)],
        ExportMetricsServiceResponse::default().encode_to_vec(),
    )
        .into_response())
}

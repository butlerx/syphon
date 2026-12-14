//! OTLP metrics over gRPC (`opentelemetry.proto.collector.metrics.v1.MetricsService`)
//! and HTTP (`POST /v1/metrics`, protobuf, optionally gzip or deflate).

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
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

use super::{Publisher, receiver_error};
use crate::{Error, metric, otlp};

const PROTOBUF: &str = "application/x-protobuf";

pub(super) async fn serve_grpc(
    listen: String,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let listener = TcpListener::bind(&listen)
        .await
        .map_err(receiver_error("otlp grpc", &listen))?;
    log::info!("otlp grpc receiver listening on {listen}");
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
            .publish(otlp::from_request(request.into_inner(), metric::now()));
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
    log::info!("otlp http receiver listening on {listen}");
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
) -> impl IntoResponse {
    let header = |name| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    };
    if !header(header::CONTENT_TYPE).starts_with(PROTOBUF) {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            [(header::CONTENT_TYPE, "text/plain")],
            b"syphon accepts OTLP/HTTP as application/x-protobuf\n".to_vec(),
        );
    }
    // RequestDecompressionLayer has already decoded gzip and deflate bodies.
    let decoded =
        ExportMetricsServiceRequest::decode(body).map_err(|err| format!("protobuf: {err}"));
    match decoded {
        Ok(request) => {
            publisher.publish(otlp::from_request(request, metric::now()));
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, PROTOBUF)],
                ExportMetricsServiceResponse::default().encode_to_vec(),
            )
        }
        Err(err) => {
            log::debug!("otlp http receiver: bad request: {err}");
            (
                StatusCode::BAD_REQUEST,
                [(header::CONTENT_TYPE, "text/plain")],
                err.into_bytes(),
            )
        }
    }
}

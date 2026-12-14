//! OTLP, OpenMetrics and the exporter, end to end over real sockets.

use std::{net::TcpListener as StdTcpListener, path::Path, time::Duration};

use opentelemetry_proto::tonic::{
    collector::metrics::v1::{
        ExportMetricsServiceRequest, metrics_service_client::MetricsServiceClient,
    },
    common::v1::{AnyValue, KeyValue, any_value},
    metrics::v1::{
        Gauge, Metric, NumberDataPoint, ResourceMetrics, ScopeMetrics, metric::Data,
        number_data_point,
    },
};
use prost::Message;
use syphon::Config;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

fn free_port() -> u16 {
    StdTcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("bind an ephemeral port")
        .port()
}

fn start(toml: &str, shutdown: &CancellationToken) -> JoinHandle<Result<(), syphon::Error>> {
    let config: Config = toml::from_str(toml).expect("test config parses");
    tokio::spawn(syphon::run(config, shutdown.clone()))
}

/// Retry `f` until it succeeds or two seconds pass.
async fn eventually<T, F: Future<Output = Option<T>>>(mut f: impl FnMut() -> F) -> T {
    for _ in 0..100 {
        if let Some(value) = f().await {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("condition never held");
}

fn gauge(name: &str, value: f64, attrs: &[(&str, &str)]) -> ExportMetricsServiceRequest {
    ExportMetricsServiceRequest {
        resource_metrics: vec![ResourceMetrics {
            scope_metrics: vec![ScopeMetrics {
                metrics: vec![Metric {
                    name: name.into(),
                    data: Some(Data::Gauge(Gauge {
                        data_points: vec![NumberDataPoint {
                            attributes: attrs
                                .iter()
                                .map(|(k, v)| KeyValue {
                                    key: (*k).into(),
                                    value: Some(AnyValue {
                                        value: Some(any_value::Value::StringValue((*v).into())),
                                    }),
                                    ..KeyValue::default()
                                })
                                .collect(),
                            time_unix_nano: 1_600_000_000_000_000_000,
                            value: Some(number_data_point::Value::AsDouble(value)),
                            ..NumberDataPoint::default()
                        }],
                    })),
                    ..Metric::default()
                }],
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }],
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[tokio::test]
async fn otlp_in_exporter_out() {
    let (grpc, http, exporter) = (free_port(), free_port(), free_port());
    let shutdown = CancellationToken::new();
    let running = start(
        &format!(
            r#"
            [metric]
            interval = "1h"
            [tcp]
            enabled = false
            [udp]
            enabled = false
            [otlp]
            enabled = true
            grpc_listen = "127.0.0.1:{grpc}"
            http_listen = "127.0.0.1:{http}"
            [[uploader.exporter]]
            listen = "127.0.0.1:{exporter}"
            pattern = "^app"
            "#
        ),
        &shutdown,
    );

    let mut client = eventually(|| async {
        MetricsServiceClient::connect(format!("http://127.0.0.1:{grpc}"))
            .await
            .ok()
    })
    .await;
    client
        .export(gauge("app.queue.depth", 3.0, &[("queue", "jobs")]))
        .await
        .expect("grpc export");

    let http_client = reqwest::Client::new();
    let response = http_client
        .post(format!("http://127.0.0.1:{http}/v1/metrics"))
        .header("content-type", "application/x-protobuf")
        .body(gauge("app.temp", 21.5, &[]).encode_to_vec())
        .send()
        .await
        .expect("http export");
    assert!(response.status().is_success());

    let scrape = |accept: &'static str| {
        let client = http_client.clone();
        async move {
            let body = client
                .get(format!("http://127.0.0.1:{exporter}/metrics"))
                .header("accept", accept)
                .send()
                .await
                .ok()?
                .text()
                .await
                .ok()?;
            body.contains("app_temp").then_some(body)
        }
    };
    let prometheus = eventually(|| scrape("text/plain")).await;
    assert_eq!(
        prometheus,
        "app_queue_depth{queue=\"jobs\"} 3\napp_temp 21.5\n"
    );
    let openmetrics = scrape("application/openmetrics-text")
        .await
        .expect("scrape");
    assert!(
        openmetrics.ends_with("app_temp 21.5\n# EOF\n"),
        "{openmetrics}"
    );

    shutdown.cancel();
    running.await.expect("task").expect("run succeeds");
}

#[tokio::test]
async fn openmetrics_in_otlp_and_push_out() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (via_otlp, via_push) = (dir.path().join("otlp.txt"), dir.path().join("push.txt"));
    let (front, back_grpc, back_push) = (free_port(), free_port(), free_port());
    let shutdown = CancellationToken::new();

    // The back instance receives what the front one forwards.
    let back = start(
        &format!(
            r#"
            [metric]
            interval = "1h"
            [tcp]
            enabled = false
            [udp]
            enabled = false
            [otlp]
            enabled = true
            grpc_listen = "127.0.0.1:{back_grpc}"
            http_listen = ""
            [openmetrics]
            enabled = true
            listen = "127.0.0.1:{back_push}"
            [[uploader.file]]
            path = "{otlp_out}"
            pattern = "^job_"
            [[uploader.file]]
            path = "{push_out}"
            pattern = "^jobs_done"
            "#,
            otlp_out = via_otlp.display(),
            push_out = via_push.display(),
        ),
        &shutdown,
    );
    let front_task = start(
        &format!(
            r#"
            [metric]
            interval = "1h"
            [tcp]
            enabled = false
            [udp]
            enabled = false
            [openmetrics]
            enabled = true
            listen = "127.0.0.1:{front}"
            [[uploader.otlp]]
            endpoint = "http://127.0.0.1:{back_grpc}"
            pattern = "^job_"
            [[uploader.openmetrics]]
            url = "http://127.0.0.1:{back_push}/metrics/job/test"
            pattern = "^jobs_done"
            "#
        ),
        &shutdown,
    );

    let client = reqwest::Client::new();
    let body = "# TYPE job_duration gauge\n\
                job_duration{queue=\"mail\"} 1.25 1600000000\n\
                # TYPE jobs_done counter\n\
                jobs_done_total 42\n\
                # EOF\n";
    eventually(|| {
        let client = client.clone();
        async move {
            client
                .post(format!("http://127.0.0.1:{front}/"))
                .header(
                    "content-type",
                    "application/openmetrics-text; version=1.0.0",
                )
                .body(body)
                .send()
                .await
                .ok()
                .filter(|r| r.status().is_success())
        }
    })
    .await;

    let otlp_line = eventually(|| async { Some(read(&via_otlp)).filter(|t| !t.is_empty()) }).await;
    assert_eq!(
        otlp_line,
        "job_duration;queue=mail;service.name=syphon 1.25 1600000000\n"
    );
    let push_line = eventually(|| async { Some(read(&via_push)).filter(|t| !t.is_empty()) }).await;
    assert!(push_line.starts_with("jobs_done_total 42 "), "{push_line}");

    shutdown.cancel();
    front_task.await.expect("task").expect("front succeeds");
    back.await.expect("task").expect("back succeeds");
}

#[tokio::test]
async fn statsd_in_statsd_out() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("statsd.txt");
    let (front, back) = (free_port(), free_port());
    let shutdown = CancellationToken::new();
    let receiver = |port: u16| {
        format!(
            r#"
            [metric]
            interval = "1h"
            [tcp]
            enabled = false
            [udp]
            enabled = false
            [statsd]
            enabled = true
            listen = "127.0.0.1:{port}"
            interval = "100ms"
            "#
        )
    };
    let back_task = start(
        &format!(
            "{}\n[[uploader.file]]\npath = \"{}\"\n",
            receiver(back),
            out.display()
        ),
        &shutdown,
    );
    let front_task = start(
        &format!(
            "{}\n[[uploader.statsd]]\nhost = \"127.0.0.1\"\nport = {back}\npattern = \"^api\"\n",
            receiver(front)
        ),
        &shutdown,
    );

    let client = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("udp client");
    // UDP has no handshake: keep sending until the front instance is listening.
    let line = eventually(|| {
        let client = &client;
        let out = &out;
        async move {
            client
                .send_to(
                    b"api.hits:1|c|#env:prod\napi.hits:2|c|#env:prod\n",
                    ("127.0.0.1", front),
                )
                .await
                .ok()?;
            tokio::time::sleep(Duration::from_millis(150)).await;
            read(out)
                .lines()
                .find(|l| l.starts_with("api.hits;env=prod "))
                .map(str::to_owned)
        }
    })
    .await;
    let value: f64 = line
        .split(' ')
        .nth(1)
        .expect("value")
        .parse()
        .expect("number");
    assert!(value >= 3.0, "{line}");

    shutdown.cancel();
    front_task.await.expect("task").expect("front succeeds");
    back_task.await.expect("task").expect("back succeeds");
}

#[tokio::test]
async fn http_layers_decompress_and_limit() {
    use std::io::Write;

    let (http, push) = (free_port(), free_port());
    let shutdown = CancellationToken::new();
    let running = start(
        &format!(
            r#"
            [metric]
            interval = "1h"
            [tcp]
            enabled = false
            [udp]
            enabled = false
            [otlp]
            enabled = true
            grpc_listen = ""
            http_listen = "127.0.0.1:{http}"
            [openmetrics]
            enabled = true
            listen = "127.0.0.1:{push}"
            "#
        ),
        &shutdown,
    );
    let client = reqwest::Client::new();

    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&gauge("app.temp", 1.0, &[]).encode_to_vec())
        .expect("gzip");
    let gzipped = gz.finish().expect("gzip");
    let status = eventually(|| {
        let (client, body) = (client.clone(), gzipped.clone());
        async move {
            Some(
                client
                    .post(format!("http://127.0.0.1:{http}/v1/metrics"))
                    .header("content-type", "application/x-protobuf")
                    .header("content-encoding", "gzip")
                    .body(body)
                    .send()
                    .await
                    .ok()?
                    .status(),
            )
        }
    })
    .await;
    assert!(status.is_success(), "gzip OTLP: {status}");

    let huge = "a 1\n".repeat(5 * 1024 * 1024);
    let status = eventually(|| {
        let (client, body) = (client.clone(), huge.clone());
        async move {
            Some(
                client
                    .post(format!("http://127.0.0.1:{push}/"))
                    .body(body)
                    .send()
                    .await
                    .ok()?
                    .status(),
            )
        }
    })
    .await;
    assert_eq!(status, reqwest::StatusCode::PAYLOAD_TOO_LARGE);

    shutdown.cancel();
    running.await.expect("task").expect("run succeeds");
}

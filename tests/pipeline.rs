//! End to end: real sockets in, real sockets and files out.

use std::{net::TcpListener as StdTcpListener, time::Duration};

use syphon::{Config, Error};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
};
use tokio_util::sync::CancellationToken;

/// A port that was free a moment ago.
fn free_port() -> u16 {
    StdTcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("bind an ephemeral port")
        .port()
}

fn config(toml: &str) -> Config {
    toml::from_str(toml).expect("test config parses")
}

/// Retry until the receiver is listening.
async fn connect(port: u16) -> TcpStream {
    for _ in 0..50 {
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)).await {
            return stream;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("receiver on {port} never started");
}

#[tokio::test]
async fn routes_tcp_and_udp_to_matching_uploaders() {
    let dir = tempfile::tempdir().expect("tempdir");
    let all = dir.path().join("all.txt");
    let only_b = dir.path().join("b.txt");
    let (tcp_in, udp_in) = (free_port(), free_port());
    let carbon = TcpListener::bind("127.0.0.1:0").await.expect("fake carbon");
    let carbon_port = carbon.local_addr().expect("addr").port();

    let config = config(&format!(
        r#"
        [metric]
        interval = "1h"
        [tcp]
        listen = "127.0.0.1:{tcp_in}"
        [udp]
        listen = "127.0.0.1:{udp_in}"
        [[uploader.file]]
        path = "{all}"
        [[uploader.file]]
        path = "{only_b}"
        pattern = "^b\\."
        [[uploader.tcp]]
        host = "127.0.0.1"
        port = {carbon_port}
        "#,
        all = all.display(),
        only_b = only_b.display(),
    ));
    let shutdown = CancellationToken::new();
    let running = tokio::spawn(syphon::run(config, shutdown.clone()));

    let mut tcp = connect(tcp_in).await;
    tcp.write_all(b"a.one 1 100\nb.two;dc=x 2 200\nnot a metric line\n")
        .await
        .expect("send tcp");
    tcp.shutdown().await.expect("close tcp");
    let udp = UdpSocket::bind("127.0.0.1:0").await.expect("udp client");
    udp.send_to(b"b.three 3 300\n", ("127.0.0.1", udp_in))
        .await
        .expect("send udp");

    let (mut upstream, _) = tokio::time::timeout(Duration::from_secs(5), carbon.accept())
        .await
        .expect("uploader connects")
        .expect("accept");
    tokio::time::sleep(Duration::from_millis(200)).await;
    shutdown.cancel();
    running.await.expect("run task").expect("run succeeds");

    let mut forwarded = String::new();
    upstream
        .read_to_string(&mut forwarded)
        .await
        .expect("read forwarded");
    // The shutdown report of syphon's own counters goes through the pipeline too.
    let sorted = |text: String| {
        let mut lines: Vec<String> = text
            .lines()
            .filter(|line| !line.starts_with("syphon."))
            .map(str::to_owned)
            .collect();
        lines.sort();
        lines
    };
    let expected = ["a.one 1 100", "b.three 3 300", "b.two;dc=x 2 200"];
    assert_eq!(sorted(forwarded), expected);
    assert_eq!(
        sorted(std::fs::read_to_string(&all).expect("all.txt")),
        expected
    );
    assert_eq!(
        sorted(std::fs::read_to_string(&only_b).expect("b.txt")),
        ["b.three 3 300", "b.two;dc=x 2 200"]
    );
}

#[tokio::test]
async fn internal_metrics_are_reported_on_shutdown() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("out.txt");
    let input = dir.path().join("in.txt");
    std::fs::write(&input, "x 1 1\ny 2 2\n").expect("write input");
    let config = config(&format!(
        r#"
        [metric]
        interval = "1h"
        prefix = "syphon.test"
        [tcp]
        enabled = false
        [udp]
        enabled = false
        [file]
        enabled = true
        path = "{input}"
        [[uploader.file]]
        path = "{out}"
        "#,
        input = input.display(),
        out = out.display(),
    ));
    let shutdown = CancellationToken::new();
    let running = tokio::spawn(syphon::run(config, shutdown.clone()));
    tokio::time::sleep(Duration::from_millis(200)).await;
    shutdown.cancel();
    running.await.expect("run task").expect("run succeeds");

    let written = std::fs::read_to_string(&out).expect("out.txt");
    assert!(written.contains("x 1 1\n") && written.contains("y 2 2\n"));
    assert!(
        written.contains("syphon.test.receiver.file.received 2 "),
        "{written}"
    );
}

#[tokio::test]
async fn address_in_use_is_an_error() {
    let taken = StdTcpListener::bind("127.0.0.1:0").expect("bind");
    let port = taken.local_addr().expect("addr").port();
    let config = config(&format!(
        "[tcp]\nlisten = \"127.0.0.1:{port}\"\n[udp]\nenabled = false"
    ));
    let err = syphon::run(config, CancellationToken::new())
        .await
        .expect_err("bind fails");
    assert!(
        matches!(
            err,
            Error::Receiver {
                receiver: "tcp",
                ..
            }
        ),
        "{err}"
    );
}

#[tokio::test]
async fn invalid_pattern_is_an_error() {
    let config = config("[[uploader.file]]\npath = \"x\"\npattern = \"(\"");
    let err = syphon::run(config, CancellationToken::new())
        .await
        .expect_err("pattern fails");
    assert!(matches!(err, Error::Pattern { .. }), "{err}");
}

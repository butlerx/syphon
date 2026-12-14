use std::{fmt::Write, net::TcpListener as StdTcpListener, time::Duration};

use syphon::Error;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
};
use tokio_util::sync::CancellationToken;

use super::{config, connect, eventually, free_port, read};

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
    // Every uploader gets every metric at once, so once the file has them all,
    // the tcp uploader has them queued and drains them on shutdown.
    eventually(|| async { (read(&all).lines().count() >= 3).then_some(()) }).await;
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
    eventually(|| async {
        let written = read(&out);
        (written.contains("x 1 1\n") && written.contains("y 2 2\n")).then_some(())
    })
    .await;
    shutdown.cancel();
    running.await.expect("run task").expect("run succeeds");

    let written = std::fs::read_to_string(&out).expect("out.txt");
    assert!(written.contains("x 1 1\n") && written.contains("y 2 2\n"));
    let received = written
        .lines()
        .find(|line| line.starts_with("syphon.receiver.data_point.received;"))
        .unwrap_or_else(|| panic!("no received counter in {written}"));
    assert!(received.contains(";host.name="), "{received}");
    assert!(
        received.contains(";otel.component.type=file 2 "),
        "{received}"
    );
}

#[tokio::test]
async fn internal_metrics_can_have_their_own_uploaders() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data.txt");
    let own = dir.path().join("own.txt");
    let input = dir.path().join("in.txt");
    std::fs::write(&input, "x 1 1\n").expect("write input");
    let config = config(&format!(
        r#"
        [metric]
        interval = "1h"
        [[metric.uploader.file]]
        path = "{own}"
        [tcp]
        enabled = false
        [udp]
        enabled = false
        [file]
        enabled = true
        path = "{input}"
        [[uploader.file]]
        path = "{data}"
        "#,
        input = input.display(),
        data = data.display(),
        own = own.display(),
    ));
    let shutdown = CancellationToken::new();
    let running = tokio::spawn(syphon::run(config, shutdown.clone()));
    eventually(|| async { read(&data).contains("x 1 1\n").then_some(()) }).await;
    shutdown.cancel();
    running.await.expect("run task").expect("run succeeds");

    let data = std::fs::read_to_string(&data).expect("data.txt");
    assert_eq!(data, "x 1 1\n", "no internal metrics mixed in");
    let own = std::fs::read_to_string(&own).expect("own.txt");
    assert!(
        own.contains("syphon.uploader.data_point.exported;host.name="),
        "{own}"
    );
    assert!(own.contains("otel.component.name=file.0;"), "{own}");
    assert!(
        own.contains("otel.component.name=metric.file.0;"),
        "the metric uploader reports itself too: {own}"
    );
}

#[tokio::test]
async fn a_taken_address_stops_syphon() {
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
async fn an_invalid_pattern_stops_syphon() {
    let config = config("[[uploader.file]]\npath = \"x\"\npattern = \"(\"");
    let err = syphon::run(config, CancellationToken::new())
        .await
        .expect_err("pattern fails");
    assert!(matches!(err, Error::Pattern { .. }), "{err}");
}

/// A file far larger than the channel and the uploader buffer goes through
/// whole: the file receiver waits for the uploader instead of outrunning it.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_file_is_forwarded_without_drops() {
    const LINES: usize = 200_000;
    let dir = tempfile::tempdir().expect("tempdir");
    let input = dir.path().join("in.txt");
    let out = dir.path().join("out.txt");
    let text = (0..LINES).fold(String::new(), |mut text, i| {
        writeln!(text, "m.{i} {i} 1").expect("writing to a String never fails");
        text
    });
    std::fs::write(&input, text).expect("write input");
    let config = config(&format!(
        r#"
        [metric]
        interval = "1h"
        [tcp]
        enabled = false
        [udp]
        enabled = false
        [file]
        enabled = true
        path = "{input}"
        [[uploader.file]]
        path = "{out}"
        pattern = "^m\\."
        "#,
        input = input.display(),
        out = out.display(),
    ));
    let shutdown = CancellationToken::new();
    let running = tokio::spawn(syphon::run(config, shutdown.clone()));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while read(&out).lines().count() < LINES && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    shutdown.cancel();
    running.await.expect("run task").expect("run succeeds");
    assert_eq!(read(&out).lines().count(), LINES);
}

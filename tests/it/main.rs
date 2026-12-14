//! End to end: real sockets in, real sockets and files out. One test binary,
//! a module per area, sharing the fixtures below.

mod formats;
mod pipeline;

use std::{net::TcpListener as StdTcpListener, path::Path, time::Duration};

use syphon::Config;
use tokio::{net::TcpStream, task::JoinHandle};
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

/// Run syphon with `toml` until `shutdown`.
fn start(toml: &str, shutdown: &CancellationToken) -> JoinHandle<Result<(), syphon::Error>> {
    tokio::spawn(syphon::run(config(toml), shutdown.clone()))
}

/// Retry `f` until it returns `Some` or two seconds pass.
async fn eventually<T, F: Future<Output = Option<T>>>(mut f: impl FnMut() -> F) -> T {
    for _ in 0..100 {
        if let Some(value) = f().await {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("condition never held");
}

/// Connect once the receiver on `port` is listening.
async fn connect(port: u16) -> TcpStream {
    eventually(|| async move { TcpStream::connect(("127.0.0.1", port)).await.ok() }).await
}

/// A file's contents, or empty if it doesn't exist yet.
fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

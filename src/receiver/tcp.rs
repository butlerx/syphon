//! Graphite plaintext over TCP, one metric per line.

use std::{sync::Arc, time::Duration};

use futures_util::{FutureExt, StreamExt};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
};
use tokio_util::{
    codec::{FramedRead, LinesCodec},
    sync::CancellationToken,
};

use super::{Publisher, receiver_error};
use crate::{Error, channel::CHUNK};

/// Longest line accepted. Longer lines are dropped, and the connection with them.
const MAX_LINE: usize = 64 * 1024;

/// A connection that sends nothing for this long is closed.
const IDLE: Duration = Duration::from_secs(10 * 60);

/// Connections open at once. New ones past this are closed straight away.
const MAX_CONNECTIONS: usize = 10_000;

pub(super) async fn serve(
    listen: String,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let listener = TcpListener::bind(&listen)
        .await
        .map_err(receiver_error("tcp", &listen))?;
    tracing::info!(receiver = "tcp", %listen, "receiver listening");
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    // Warned that connections are being refused, since the last one accepted.
    let mut refusing = false;
    loop {
        let accepted = tokio::select! {
            () = shutdown.cancelled() => return Ok(()),
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, peer)) => {
                let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                    drop(stream);
                    if !refusing {
                        refusing = true;
                        tracing::warn!(
                            receiver = "tcp",
                            %listen,
                            max = MAX_CONNECTIONS,
                            "too many connections, refusing new ones"
                        );
                    }
                    continue;
                };
                refusing = false;
                tracing::debug!(receiver = "tcp", %peer, "connection accepted");
                let (publisher, shutdown) = (publisher.clone(), shutdown.clone());
                tokio::spawn(async move {
                    connection(stream, publisher, shutdown).await;
                    drop(permit);
                });
            }
            // Accept errors (fd exhaustion, aborted handshakes) are per connection.
            Err(err) => tracing::warn!(receiver = "tcp", %listen, error = %err, "accept failed"),
        }
    }
}

async fn connection(stream: TcpStream, publisher: Publisher, shutdown: CancellationToken) {
    let mut lines = FramedRead::new(stream, LinesCodec::new_with_max_length(MAX_LINE));
    let mut text = String::new();
    loop {
        let line = tokio::select! {
            () = shutdown.cancelled() => return,
            line = tokio::time::timeout(IDLE, lines.next()) => line,
        };
        let Ok(line) = line else {
            tracing::debug!(receiver = "tcp", "closing idle connection");
            return;
        };
        let mut open = take(line, &mut text);
        // Lines already read go out together, without waiting for more.
        for _ in 1..CHUNK {
            match lines.next().now_or_never() {
                Some(line) if open => open = take(line, &mut text),
                _ => break,
            }
        }
        publisher.publish_graphite(&text).await;
        text.clear();
        if !open {
            return;
        }
    }
}

/// Add a line read to `text`. Returns whether the connection is still open.
fn take(
    line: Option<Result<String, tokio_util::codec::LinesCodecError>>,
    text: &mut String,
) -> bool {
    match line {
        Some(Ok(line)) => {
            text.push_str(&line);
            text.push('\n');
            true
        }
        Some(Err(err)) => {
            tracing::warn!(receiver = "tcp", error = %err, "dropping connection");
            false
        }
        None => false,
    }
}

//! Graphite plaintext over TCP, one metric per line.

use futures_util::StreamExt;
use tokio::net::{TcpListener, TcpStream};
use tokio_util::{
    codec::{FramedRead, LinesCodec},
    sync::CancellationToken,
};

use super::{Publisher, receiver_error};
use crate::Error;

/// Longest line accepted. Longer lines are dropped, and the connection with them.
const MAX_LINE: usize = 64 * 1024;

pub(super) async fn serve(
    listen: String,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let listener = TcpListener::bind(&listen)
        .await
        .map_err(receiver_error("tcp", &listen))?;
    tracing::info!(receiver = "tcp", %listen, "receiver listening");
    loop {
        let accepted = tokio::select! {
            () = shutdown.cancelled() => return Ok(()),
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, peer)) => {
                tracing::debug!(receiver = "tcp", %peer, "connection accepted");
                tokio::spawn(connection(stream, publisher.clone(), shutdown.clone()));
            }
            // Accept errors (fd exhaustion, aborted handshakes) are per connection.
            Err(err) => tracing::warn!(receiver = "tcp", %listen, error = %err, "accept failed"),
        }
    }
}

async fn connection(stream: TcpStream, publisher: Publisher, shutdown: CancellationToken) {
    let mut lines = FramedRead::new(stream, LinesCodec::new_with_max_length(MAX_LINE));
    loop {
        let line = tokio::select! {
            () = shutdown.cancelled() => return,
            line = lines.next() => line,
        };
        match line {
            Some(Ok(line)) => publisher.publish_graphite(&line),
            Some(Err(err)) => {
                tracing::warn!(receiver = "tcp", error = %err, "dropping connection");
                return;
            }
            None => return,
        }
    }
}

//! Graphite plaintext over TCP. Reconnects on the next batch after a failure.

use std::{io, sync::Arc};

use tokio::{io::AsyncWriteExt, net::TcpStream, time::timeout};

use super::Sink;
use crate::{format::graphite, metric::Metric};

pub(crate) struct Tcp {
    address: String,
    stream: Option<TcpStream>,
}

impl Tcp {
    pub(crate) fn new(address: String) -> Self {
        Self {
            address,
            stream: None,
        }
    }
}

impl Sink for Tcp {
    async fn send(&mut self, batch: &[Arc<Metric>]) -> io::Result<()> {
        let mut stream = if let Some(stream) = self.stream.take() {
            stream
        } else {
            let stream =
                timeout(super::CONNECT_TIMEOUT, TcpStream::connect(&self.address)).await??;
            tracing::info!(address = %self.address, "tcp uploader connected");
            stream
        };
        timeout(
            super::REQUEST_TIMEOUT,
            stream.write_all(graphite::lines(batch).as_bytes()),
        )
        .await??;
        // Only a stream that took the whole batch is kept; a broken one is
        // dropped here and the next batch reconnects.
        self.stream = Some(stream);
        Ok(())
    }
}

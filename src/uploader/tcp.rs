//! Graphite plaintext over TCP. Reconnects on the next batch after a failure.

use std::{io, sync::Arc};

use tokio::{io::AsyncWriteExt, net::TcpStream};

use super::{Sink, graphite};
use crate::metric::Metric;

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
            let stream = TcpStream::connect(&self.address).await?;
            log::info!("connected to {}", self.address);
            stream
        };
        stream.write_all(graphite(batch).as_bytes()).await?;
        // Only a stream that took the whole batch is kept; a broken one is
        // dropped here and the next batch reconnects.
        self.stream = Some(stream);
        Ok(())
    }
}

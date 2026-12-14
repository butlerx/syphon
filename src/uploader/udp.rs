//! Graphite plaintext over UDP, packed into datagrams that fit a typical MTU.

use std::{io, sync::Arc};

use tokio::net::UdpSocket;

use super::Sink;
use crate::{format::graphite, metric::Metric};

/// Datagrams are kept under a 1500-byte Ethernet MTU minus IP and UDP headers,
/// so they aren't fragmented. A single longer line is sent on its own.
const MAX_DATAGRAM: usize = 1432;

pub(crate) struct Udp {
    address: String,
    socket: Option<UdpSocket>,
}

impl Udp {
    pub(crate) fn new(address: String) -> Self {
        Self {
            address,
            socket: None,
        }
    }

    async fn connect(&self) -> io::Result<UdpSocket> {
        let remote = tokio::net::lookup_host(&self.address)
            .await?
            .next()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "address resolved to nothing")
            })?;
        let local = if remote.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let socket = UdpSocket::bind(local).await?;
        socket.connect(remote).await?;
        tracing::info!(address = %self.address, "udp uploader sending");
        Ok(socket)
    }
}

impl Sink for Udp {
    async fn send(&mut self, batch: &[Arc<Metric>]) -> io::Result<()> {
        let socket = match self.socket.take() {
            Some(socket) => socket,
            None => self.connect().await?,
        };
        for datagram in pack(batch) {
            socket.send(datagram.as_bytes()).await?;
        }
        self.socket = Some(socket);
        Ok(())
    }
}

/// Graphite lines grouped into datagrams of at most `MAX_DATAGRAM` bytes.
fn pack(batch: &[Arc<Metric>]) -> Vec<String> {
    let mut datagrams: Vec<String> = Vec::new();
    let mut line = String::new();
    for metric in batch {
        line.clear();
        graphite::write_line(&mut line, metric);
        match datagrams.last_mut() {
            Some(last) if last.len() + line.len() <= MAX_DATAGRAM => last.push_str(&line),
            _ => {
                let mut datagram = String::with_capacity(MAX_DATAGRAM.max(line.len()));
                datagram.push_str(&line);
                datagrams.push(datagram);
            }
        }
    }
    datagrams
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn metric(path: &str) -> Arc<Metric> {
        Arc::new(Metric {
            path: path.into(),
            tags: BTreeMap::new(),
            value: 1.0,
            timestamp: 1,
            ..Metric::default()
        })
    }

    #[test]
    fn packs_lines_under_the_limit() {
        let batch: Vec<_> = (0..200)
            .map(|i| metric(&format!("some.metric.{i:03}")))
            .collect();
        let datagrams = pack(&batch);
        assert!(datagrams.len() > 1);
        assert!(datagrams.iter().all(|d| d.len() <= MAX_DATAGRAM));
        assert_eq!(datagrams.concat().lines().count(), 200);
    }

    #[test]
    fn oversized_line_goes_alone() {
        let batch = [metric("a"), metric(&"x".repeat(MAX_DATAGRAM)), metric("b")];
        assert_eq!(pack(&batch).len(), 3);
    }
}

//! Graphite plaintext over UDP. A datagram can hold several lines.

use tokio_util::sync::CancellationToken;

use super::{Publisher, bind_udp, receiver_error};
use crate::Error;

/// The largest UDP payload.
const MAX_DATAGRAM: usize = 65_535;

pub(super) async fn serve(
    listen: String,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let socket = bind_udp(&listen)
        .await
        .map_err(receiver_error("udp", &listen))?;
    tracing::info!(receiver = "udp", %listen, "receiver listening");
    let mut buf = vec![0; MAX_DATAGRAM];
    loop {
        let received = tokio::select! {
            () = shutdown.cancelled() => return Ok(()),
            received = socket.recv_from(&mut buf) => received,
        };
        match received {
            Ok((len, _)) => {
                publisher
                    .publish_graphite(&String::from_utf8_lossy(&buf[..len]))
                    .await;
            }
            // Errors such as ICMP port unreachable belong to one packet, not the socket.
            Err(err) => tracing::warn!(receiver = "udp", %listen, error = %err, "receive failed"),
        }
    }
}

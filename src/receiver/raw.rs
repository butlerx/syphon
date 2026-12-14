//! Promiscuous UDP: copy datagrams addressed to a port from a raw socket, so
//! syphon sees traffic for a port another process already owns. Linux only, and
//! needs `CAP_NET_RAW`.

use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
};

use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio_util::sync::CancellationToken;

use super::{Publisher, receiver_error};
use crate::Error;

/// An IPv4 packet carries at most 65,535 bytes.
const MAX_PACKET: usize = 65_535;

pub(super) async fn serve(
    listen: String,
    publisher: Publisher,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let error = |source| receiver_error("udp (promiscuous)", &listen)(source);
    let target: SocketAddrV4 = tokio::net::lookup_host(&listen)
        .await
        .map_err(error)?
        .find_map(|addr| match addr {
            std::net::SocketAddr::V4(v4) => Some(v4),
            std::net::SocketAddr::V6(_) => None,
        })
        .ok_or_else(|| {
            error(io::Error::new(
                io::ErrorKind::InvalidInput,
                "promiscuous mode needs an IPv4 address",
            ))
        })?;
    let socket = Socket::new(Domain::IPV4, Type::RAW, Some(Protocol::UDP)).map_err(error)?;
    socket.set_nonblocking(true).map_err(error)?;
    // tokio has no raw socket type, but recv on a raw socket is the same syscall,
    // so a UdpSocket wrapper gives safe async reads. Each read is one IP packet.
    let socket = UdpSocket::from_std(socket.into()).map_err(error)?;
    tracing::info!(receiver = "udp", %target, "copying traffic (promiscuous)");

    let mut buf = vec![0; MAX_PACKET];
    loop {
        let received = tokio::select! {
            () = shutdown.cancelled() => return Ok(()),
            received = socket.recv(&mut buf) => received,
        };
        match received {
            Ok(len) => {
                if let Some(payload) = udp_payload(&buf[..len], target) {
                    publisher.publish_graphite(&String::from_utf8_lossy(payload));
                }
            }
            Err(err) => {
                tracing::warn!(receiver = "udp", %listen, error = %err, "receive failed (promiscuous)");
            }
        }
    }
}

/// The payload of an IPv4 UDP packet sent to `target`, or `None` for anything else.
/// An unspecified target IP (`0.0.0.0`) matches every destination address.
fn udp_payload(packet: &[u8], target: SocketAddrV4) -> Option<&[u8]> {
    let version_ihl = *packet.first()?;
    if version_ihl >> 4 != 4 {
        return None;
    }
    let header_len = usize::from(version_ihl & 0x0f) * 4;
    let destination = Ipv4Addr::from(<[u8; 4]>::try_from(packet.get(16..20)?).ok()?);
    if !target.ip().is_unspecified() && destination != *target.ip() {
        return None;
    }
    let udp = packet.get(header_len..)?;
    let port = u16::from_be_bytes([*udp.get(2)?, *udp.get(3)?]);
    if port != target.port() {
        return None;
    }
    let udp_len = usize::from(u16::from_be_bytes([*udp.get(4)?, *udp.get(5)?]));
    udp.get(8..udp_len.min(udp.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal IPv4 + UDP packet to `dst:port` carrying `payload`.
    fn packet(dst: [u8; 4], port: u16, payload: &[u8]) -> Vec<u8> {
        let udp_len = u16::try_from(8 + payload.len()).expect("small payload");
        let mut ip = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 17, 0, 0, 10, 0, 0, 1];
        ip.extend_from_slice(&dst);
        ip.extend_from_slice(&40_000_u16.to_be_bytes());
        ip.extend_from_slice(&port.to_be_bytes());
        ip.extend_from_slice(&udp_len.to_be_bytes());
        ip.extend_from_slice(&[0, 0]);
        ip.extend_from_slice(payload);
        ip
    }

    const TARGET: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 2003);

    #[test]
    fn extracts_payload_for_target() {
        let pkt = packet([127, 0, 0, 1], 2003, b"a 1 1\n");
        assert_eq!(udp_payload(&pkt, TARGET), Some(&b"a 1 1\n"[..]));
    }

    #[test]
    fn ignores_other_ports_and_addresses() {
        assert_eq!(udp_payload(&packet([127, 0, 0, 1], 53, b"x"), TARGET), None);
        assert_eq!(
            udp_payload(&packet([10, 0, 0, 2], 2003, b"x"), TARGET),
            None
        );
    }

    #[test]
    fn unspecified_target_matches_any_address() {
        let any = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 2003);
        assert_eq!(
            udp_payload(&packet([10, 0, 0, 2], 2003, b"x"), any),
            Some(&b"x"[..])
        );
    }

    #[test]
    fn rejects_truncated_packets() {
        assert_eq!(udp_payload(&[0x45, 0, 0], TARGET), None);
        assert_eq!(udp_payload(&[], TARGET), None);
    }
}

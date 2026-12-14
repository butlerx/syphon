//! Promiscuous TCP and UDP: copy packets addressed to a port from a raw
//! socket, so syphon sees traffic for a port another process already owns.
//! Linux only, and needs `CAP_NET_RAW`. TCP segments are put back into
//! streams by [`stream`].

// Off Linux only the parsing is built, for its tests.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

mod stream;

use std::net::{Ipv4Addr, SocketAddrV4};

#[cfg(target_os = "linux")]
pub(super) use linux::serve;
#[cfg(not(target_os = "linux"))]
pub(super) use other::serve;
use stream::Segment;

/// Which protocol a promiscuous receiver copies.
#[derive(Clone, Copy, Debug)]
pub(super) enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    fn receiver(self) -> &'static str {
        match self {
            Self::Tcp => "tcp (promiscuous)",
            Self::Udp => "udp (promiscuous)",
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{io, net::SocketAddrV4, time::Instant};

    use socket2::{Domain, Socket, Type};
    use tokio::net::UdpSocket;
    use tokio_util::sync::CancellationToken;

    use super::{Protocol, stream, tcp_segment, udp_payload};
    use crate::{
        Error,
        receiver::{Publisher, receiver_error},
    };

    /// An IPv4 packet carries at most 65,535 bytes.
    const MAX_PACKET: usize = 65_535;

    pub(in crate::receiver) async fn serve(
        listen: String,
        protocol: Protocol,
        publisher: Publisher,
        shutdown: CancellationToken,
    ) -> Result<(), Error> {
        let error = |source| receiver_error(protocol.receiver(), &listen)(source);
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
        let raw = match protocol {
            Protocol::Tcp => socket2::Protocol::TCP,
            Protocol::Udp => socket2::Protocol::UDP,
        };
        let socket = Socket::new(Domain::IPV4, Type::RAW, Some(raw)).map_err(error)?;
        socket.set_nonblocking(true).map_err(error)?;
        // tokio has no raw socket type, but recv on a raw socket is the same
        // syscall, so a UdpSocket wrapper gives safe async reads. Each read is
        // one IP packet.
        let socket = UdpSocket::from_std(socket.into()).map_err(error)?;
        tracing::info!(receiver = protocol.receiver(), %target, "copying traffic");

        let mut buf = vec![0; MAX_PACKET];
        let mut streams = stream::Streams::default();
        let mut expiry = tokio::time::interval(stream::IDLE);
        // Lines a segment finishes, sent together once it's taken.
        let mut lines = String::new();
        loop {
            let received = tokio::select! {
                () = shutdown.cancelled() => return Ok(()),
                _ = expiry.tick() => {
                    if let Some(cutoff) = Instant::now().checked_sub(stream::IDLE) {
                        streams.expire(cutoff);
                    }
                    continue;
                }
                received = socket.recv(&mut buf) => received,
            };
            let packet = match received {
                Ok(len) => &buf[..len],
                Err(err) => {
                    tracing::warn!(receiver = protocol.receiver(), %listen, error = %err, "receive failed");
                    continue;
                }
            };
            match protocol {
                Protocol::Udp => {
                    if let Some(payload) = udp_payload(packet, target) {
                        publisher
                            .publish_graphite(&String::from_utf8_lossy(payload))
                            .await;
                    }
                }
                Protocol::Tcp => {
                    if let Some(segment) = tcp_segment(packet, target) {
                        streams.segment(&segment, Instant::now(), &mut |line| {
                            lines.push_str(line);
                            lines.push('\n');
                        });
                    }
                    if !lines.is_empty() {
                        publisher.publish_graphite(&lines).await;
                        lines.clear();
                    }
                }
            }
        }
    }
}

/// Raw sockets that see another process's traffic are Linux-only.
#[cfg(not(target_os = "linux"))]
mod other {
    use tokio_util::sync::CancellationToken;

    use super::Protocol;
    use crate::{Error, receiver::Publisher};

    pub(in crate::receiver) fn serve(
        listen: String,
        protocol: Protocol,
        _publisher: Publisher,
        _shutdown: CancellationToken,
    ) -> std::future::Ready<Result<(), Error>> {
        std::future::ready(Err(Error::Receiver {
            receiver: protocol.receiver(),
            address: listen,
            source: std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "promiscuous mode needs Linux raw sockets",
            ),
        }))
    }
}

/// An IPv4 packet's transport payload, with its source and destination
/// addresses, if `protocol` matches and the destination is `target`'s address.
/// An unspecified target IP (`0.0.0.0`) matches every destination address.
fn ipv4(packet: &[u8], protocol: u8, target: SocketAddrV4) -> Option<(Ipv4Addr, Ipv4Addr, &[u8])> {
    let version_ihl = *packet.first()?;
    if version_ihl >> 4 != 4 || *packet.get(9)? != protocol {
        return None;
    }
    let header_len = usize::from(version_ihl & 0x0f) * 4;
    let total_len = usize::from(u16::from_be_bytes([*packet.get(2)?, *packet.get(3)?]));
    let source = Ipv4Addr::from(<[u8; 4]>::try_from(packet.get(12..16)?).ok()?);
    let destination = Ipv4Addr::from(<[u8; 4]>::try_from(packet.get(16..20)?).ok()?);
    if !target.ip().is_unspecified() && destination != *target.ip() {
        return None;
    }
    // Offloaded packets can report a total length of 0; trust the buffer then.
    let end = if total_len == 0 {
        packet.len()
    } else {
        total_len.min(packet.len())
    };
    Some((source, destination, packet.get(header_len..end)?))
}

/// The payload of an IPv4 UDP packet sent to `target`, or `None` for anything else.
fn udp_payload(packet: &[u8], target: SocketAddrV4) -> Option<&[u8]> {
    let (_, _, udp) = ipv4(packet, 17, target)?;
    let port = u16::from_be_bytes([*udp.get(2)?, *udp.get(3)?]);
    if port != target.port() {
        return None;
    }
    let udp_len = usize::from(u16::from_be_bytes([*udp.get(4)?, *udp.get(5)?]));
    udp.get(8..udp_len.min(udp.len()))
}

/// An IPv4 TCP segment sent to `target`, or `None` for anything else.
fn tcp_segment(packet: &[u8], target: SocketAddrV4) -> Option<Segment<'_>> {
    let (source, destination, tcp) = ipv4(packet, 6, target)?;
    let port = |at: usize| Some(u16::from_be_bytes([*tcp.get(at)?, *tcp.get(at + 1)?]));
    let destination_port = port(2)?;
    if destination_port != target.port() {
        return None;
    }
    let data_offset = usize::from(*tcp.get(12)? >> 4) * 4;
    let flags = *tcp.get(13)?;
    Some(Segment {
        source: SocketAddrV4::new(source, port(0)?),
        destination: SocketAddrV4::new(destination, destination_port),
        seq: u32::from_be_bytes(tcp.get(4..8)?.try_into().ok()?),
        syn: flags & 0x02 != 0,
        fin: flags & 0x01 != 0,
        rst: flags & 0x04 != 0,
        payload: tcp.get(data_offset..)?,
    })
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

    /// A minimal IPv4 + TCP segment to `dst:port` with `flags` and `payload`.
    fn tcp(dst: [u8; 4], port: u16, flags: u8, payload: &[u8]) -> Vec<u8> {
        let total = u16::try_from(40 + payload.len()).expect("small payload");
        let mut ip = vec![0x45, 0];
        ip.extend_from_slice(&total.to_be_bytes());
        ip.extend_from_slice(&[0, 0, 0, 0, 64, 6, 0, 0, 10, 0, 0, 1]);
        ip.extend_from_slice(&dst);
        ip.extend_from_slice(&40_000_u16.to_be_bytes());
        ip.extend_from_slice(&port.to_be_bytes());
        ip.extend_from_slice(&7_u32.to_be_bytes());
        ip.extend_from_slice(&[0, 0, 0, 0, 0x50, flags, 0, 0, 0, 0, 0, 0]);
        ip.extend_from_slice(payload);
        // Ethernet padding past the IP total length isn't payload.
        ip.extend_from_slice(&[0, 0]);
        ip
    }

    #[test]
    fn parses_tcp_segments_for_target() {
        let pkt = tcp([127, 0, 0, 1], 2003, 0x11, b"a 1 1\n");
        let segment = tcp_segment(&pkt, TARGET).expect("a segment");
        assert_eq!(
            segment,
            Segment {
                source: SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 40_000),
                destination: TARGET,
                seq: 7,
                syn: false,
                fin: true,
                rst: false,
                payload: b"a 1 1\n",
            }
        );
        assert_eq!(tcp_segment(&tcp([127, 0, 0, 1], 53, 0, b"x"), TARGET), None);
        // A UDP packet isn't a TCP segment, nor the reverse.
        assert_eq!(
            tcp_segment(&packet([127, 0, 0, 1], 2003, b"x"), TARGET),
            None
        );
        assert_eq!(udp_payload(&pkt, TARGET), None);
    }
}

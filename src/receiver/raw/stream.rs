//! TCP reassembly for promiscuous listening: syphon sees copies of the segments
//! sent to a port, not a socket's stream, so it puts each connection's bytes
//! back in order and cuts them into lines.
//!
//! The copy is best effort. A segment the kernel drops before syphon reads it
//! leaves a gap that is never retransmitted to syphon; the line it broke is
//! dropped and the stream picks up at the next newline. A connection syphon
//! joins mid-stream also starts at its first newline.

use std::{
    collections::{BTreeMap, HashMap},
    net::SocketAddrV4,
    time::{Duration, Instant},
};

/// Longest line kept, as the TCP receiver allows. Longer lines are dropped.
const MAX_LINE: usize = 64 * 1024;
/// Out-of-order bytes held per connection while waiting for a gap to fill.
const MAX_PENDING: usize = 256 * 1024;
/// Connections tracked at once. Segments of new ones beyond this are ignored
/// until idle ones expire.
const MAX_FLOWS: usize = 10_000;
/// A connection with no segments for this long is forgotten.
pub(super) const IDLE: Duration = Duration::from_secs(300);

/// One TCP segment sent to the watched port.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Segment<'a> {
    pub(super) source: SocketAddrV4,
    pub(super) destination: SocketAddrV4,
    pub(super) seq: u32,
    pub(super) syn: bool,
    pub(super) fin: bool,
    pub(super) rst: bool,
    pub(super) payload: &'a [u8],
}

/// Every tracked connection, by its two ends.
#[derive(Default)]
pub(super) struct Streams {
    flows: HashMap<(SocketAddrV4, SocketAddrV4), Flow>,
}

struct Flow {
    /// The sequence number of the next byte in order.
    next: u32,
    /// Bytes since the last newline.
    line: Vec<u8>,
    /// False until a newline marks where a line starts: after joining
    /// mid-stream, a gap, or an overlong line.
    synced: bool,
    /// Segments ahead of `next`, by sequence number.
    pending: BTreeMap<u32, Vec<u8>>,
    pending_bytes: usize,
    seen: Instant,
}

impl Flow {
    fn new(next: u32, synced: bool, now: Instant) -> Self {
        Self {
            next,
            line: Vec::new(),
            synced,
            pending: BTreeMap::new(),
            pending_bytes: 0,
            seen: now,
        }
    }

    /// Take `payload`, which starts at `seq`, and hand each finished line to
    /// `emit`.
    fn segment(&mut self, seq: u32, payload: &[u8], emit: &mut impl FnMut(&str)) {
        if payload.is_empty() {
            return;
        }
        match offset(seq, self.next) {
            ahead if ahead > 0 => self.hold(seq, payload, emit),
            behind => {
                // A retransmission: skip what was already taken.
                let skip = usize::try_from(behind.unsigned_abs()).unwrap_or(usize::MAX);
                if let Some(fresh) = payload.get(skip..).filter(|rest| !rest.is_empty()) {
                    self.take(fresh, emit);
                    self.drain(emit);
                }
            }
        }
    }

    /// Keep a segment that arrived early. With too much held, the gap is
    /// given up on: the broken line is dropped and reading moves to the
    /// earliest held segment.
    fn hold(&mut self, seq: u32, payload: &[u8], emit: &mut impl FnMut(&str)) {
        self.pending_bytes += payload.len();
        if let Some(replaced) = self.pending.insert(seq, payload.to_vec()) {
            self.pending_bytes -= replaced.len();
        }
        if self.pending_bytes > MAX_PENDING {
            let first = self.earliest();
            self.line.clear();
            self.synced = false;
            self.next = first;
            self.drain(emit);
        }
    }

    /// The held segment nearest `next`, in sequence order (which wraps): the
    /// first at or after `next`, else the first after wrapping past zero.
    fn earliest(&self) -> u32 {
        self.pending
            .range(self.next..)
            .next()
            .or_else(|| self.pending.range(..self.next).next())
            .map_or(self.next, |(seq, _)| *seq)
    }

    /// Take held segments that are now in order.
    fn drain(&mut self, emit: &mut impl FnMut(&str)) {
        while let Some(seq) = (!self.pending.is_empty())
            .then(|| self.earliest())
            .filter(|seq| offset(*seq, self.next) <= 0)
        {
            let payload = self.pending.remove(&seq).unwrap_or_default();
            self.pending_bytes -= payload.len();
            let skip = usize::try_from(offset(seq, self.next).unsigned_abs()).unwrap_or(usize::MAX);
            if let Some(fresh) = payload.get(skip..) {
                self.take(fresh, emit);
            }
        }
    }

    /// Append in-order bytes and emit every line they finish.
    fn take(&mut self, bytes: &[u8], emit: &mut impl FnMut(&str)) {
        self.next = self
            .next
            .wrapping_add(u32::try_from(bytes.len()).unwrap_or(u32::MAX));
        let mut bytes = bytes;
        if !self.synced {
            let Some(newline) = bytes.iter().position(|b| *b == b'\n') else {
                return;
            };
            bytes = &bytes[newline + 1..];
            self.synced = true;
        }
        for chunk in bytes.split_inclusive(|b| *b == b'\n') {
            match chunk.strip_suffix(b"\n") {
                Some(rest) => {
                    if self.synced {
                        self.line.extend_from_slice(rest);
                        emit(&String::from_utf8_lossy(&self.line));
                    }
                    self.line.clear();
                    self.synced = true;
                }
                None => self.line.extend_from_slice(chunk),
            }
            if self.line.len() > MAX_LINE {
                self.line.clear();
                self.synced = false;
            }
        }
    }

    /// The connection closed: a last line without a newline still counts, as
    /// it does for the TCP receiver, if nothing before it is missing.
    fn finish(self, emit: &mut impl FnMut(&str)) {
        if self.synced && self.pending.is_empty() && !self.line.is_empty() {
            emit(&String::from_utf8_lossy(&self.line));
        }
    }
}

/// How far `seq` is ahead of `next` (negative: behind), allowing for wrap.
fn offset(seq: u32, next: u32) -> i64 {
    i64::from(seq.wrapping_sub(next).cast_signed())
}

impl Streams {
    /// Take one segment and hand each line it finishes to `emit`.
    pub(super) fn segment(
        &mut self,
        segment: &Segment<'_>,
        now: Instant,
        emit: &mut impl FnMut(&str),
    ) {
        let key = (segment.source, segment.destination);
        if segment.rst {
            // An aborted connection's last partial line isn't trusted.
            self.flows.remove(&key);
            return;
        }
        if segment.syn {
            // A new connection: data starts after the SYN's own sequence number.
            self.flows.remove(&key);
            if self.flows.len() < MAX_FLOWS {
                let next = segment.seq.wrapping_add(1);
                self.flows.insert(key, Flow::new(next, true, now));
            }
        }
        if !self.flows.contains_key(&key) {
            if segment.payload.is_empty() || self.flows.len() >= MAX_FLOWS {
                return;
            }
            // Joined mid-stream: start at the first newline.
            self.flows.insert(key, Flow::new(segment.seq, false, now));
        }
        let Some(flow) = self.flows.get_mut(&key) else {
            return;
        };
        flow.seen = now;
        let seq = if segment.syn {
            segment.seq.wrapping_add(1)
        } else {
            segment.seq
        };
        flow.segment(seq, segment.payload, emit);
        if segment.fin
            && let Some(flow) = self.flows.remove(&key)
        {
            flow.finish(emit);
        }
    }

    /// Forget connections idle since before `cutoff`.
    pub(super) fn expire(&mut self, cutoff: Instant) {
        self.flows.retain(|_, flow| flow.seen >= cutoff);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.flows.len()
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    const CLIENT: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 40_000);
    const SERVER: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 2003);

    fn segment(seq: u32, payload: &[u8]) -> Segment<'_> {
        Segment {
            source: CLIENT,
            destination: SERVER,
            seq,
            syn: false,
            fin: false,
            rst: false,
            payload,
        }
    }

    fn syn(seq: u32) -> Segment<'static> {
        Segment {
            syn: true,
            ..segment(seq, b"")
        }
    }

    fn fin(seq: u32, payload: &[u8]) -> Segment<'_> {
        Segment {
            fin: true,
            ..segment(seq, payload)
        }
    }

    /// Every line the segments finish, fed in order.
    fn lines(segments: &[Segment<'_>]) -> Vec<String> {
        let mut streams = Streams::default();
        let mut out = Vec::new();
        let now = Instant::now();
        for s in segments {
            streams.segment(s, now, &mut |line| out.push(line.to_owned()));
        }
        out
    }

    #[test]
    fn splits_a_stream_into_lines_across_segments() {
        assert_eq!(
            lines(&[syn(99), segment(100, b"a 1 1\nb 2"), segment(109, b" 2\n")]),
            ["a 1 1", "b 2 2"]
        );
    }

    #[test]
    fn reorders_early_segments_and_skips_retransmissions() {
        assert_eq!(
            lines(&[
                syn(99),
                segment(106, b"b 2 2\n"),
                segment(100, b"a 1 1\n"),
                segment(100, b"a 1 1\n"),
                segment(102, b"1 1\nb 2 2\nc 3 3\n"),
            ]),
            ["a 1 1", "b 2 2", "c 3 3"]
        );
    }

    #[test]
    fn joining_mid_stream_starts_at_a_newline() {
        assert_eq!(lines(&[segment(500, b"1 1\nb 2 2\n")]), ["b 2 2"]);
    }

    #[test]
    fn a_last_line_without_newline_counts_on_fin_not_rst() {
        assert_eq!(lines(&[syn(0), fin(1, b"a 1 1")]), ["a 1 1"]);
        let rst = Segment {
            rst: true,
            ..segment(6, b"")
        };
        assert!(lines(&[syn(0), segment(1, b"a 1 1"), rst]).is_empty());
    }

    #[test]
    fn sequence_numbers_wrap() {
        assert_eq!(
            lines(&[
                syn(u32::MAX - 2),
                segment(u32::MAX - 1, b"a 1"),
                segment(1, b" 1\n")
            ]),
            ["a 1 1"]
        );
    }

    #[test]
    fn overlong_lines_are_dropped() {
        let long = vec![b'x'; MAX_LINE + 1];
        let seq = u32::try_from(long.len()).expect("small");
        assert_eq!(
            lines(&[syn(0), segment(1, &long), segment(1 + seq, b"\na 1 1\n")]),
            ["a 1 1"]
        );
    }

    #[test]
    fn a_gap_that_never_fills_is_given_up_on() {
        let chunk = vec![b'x'; MAX_PENDING / 2];
        let len = u32::try_from(chunk.len()).expect("small");
        let mut tail = chunk.clone();
        tail.extend_from_slice(b"\na 1 1\n");
        // Bytes 1..10 never arrive; everything after is held until too much is.
        assert_eq!(
            lines(&[
                syn(0),
                segment(10, &chunk),
                segment(10 + len, &chunk),
                segment(10 + 2 * len, &tail),
            ]),
            ["a 1 1"]
        );
    }

    #[test]
    fn many_tiny_early_segments_drain_in_order() {
        // Byte 1 arrives last; 20,000 one-byte segments wait for it.
        let text: Vec<u8> = b"x".repeat(20_000).into_iter().chain(*b"\n").collect();
        let mut segments = vec![syn(0)];
        segments.extend((1..text.len()).map(|i| {
            let seq = u32::try_from(i + 1).expect("small");
            segment(seq, &text[i..=i])
        }));
        segments.push(segment(1, &text[..1]));
        assert_eq!(lines(&segments), ["x".repeat(20_000)]);
    }

    #[test]
    fn a_resent_early_segment_is_counted_once() {
        let mut flow = Flow::new(0, true, Instant::now());
        flow.segment(10, b"abc", &mut |_| {});
        flow.segment(10, b"abc", &mut |_| {});
        assert_eq!(flow.pending_bytes, 3);
    }

    #[test]
    fn idle_connections_expire() {
        let mut streams = Streams::default();
        let then = Instant::now();
        streams.segment(&syn(0), then, &mut |_| {});
        assert_eq!(streams.len(), 1);
        streams.expire(then + Duration::from_secs(1));
        assert_eq!(streams.len(), 0);
    }
}

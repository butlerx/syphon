//! The pipe from receivers to uploaders: a broadcast of metric chunks, paced
//! to the uploaders that are keeping up.
//!
//! Each uploader publishes its [`Load`]. A receiver waits before sending while
//! any healthy uploader's queue is past its high-water mark. An uploader whose
//! last send failed, or whose send in flight has run longer than [`STALL`], is
//! not waited for: its buffer drops its oldest metrics instead. So a slow but
//! working destination slows the receivers, and a dead one doesn't.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use tokio::{
    sync::{Notify, broadcast},
    time::Instant,
};

use crate::metric::Metric;

/// Most metrics in one chunk, and in one uploader batch.
pub(crate) const CHUNK: usize = 1024;

/// Chunks the channel keeps for an uploader that hasn't read them yet. Pacing
/// keeps it near empty: uploaders read it even while their sends are slow.
const CAPACITY: usize = 1024;

/// A send in flight longer than this stops holding receivers back.
const STALL: Duration = Duration::from_secs(1);

/// How often a waiting receiver looks again, to notice a send that stalled.
const RECHECK: Duration = Duration::from_millis(100);

/// Metrics sent together. `first` numbers the first of them among every metric
/// sent on the channel, so an uploader that missed chunks knows how many
/// metrics it missed.
pub(crate) struct Chunk {
    pub(crate) first: u64,
    pub(crate) metrics: Vec<Arc<Metric>>,
}

pub(crate) type Receiver = broadcast::Receiver<Arc<Chunk>>;

/// The sending side. Cloned by every receiver; the channel closes when the last
/// clone drops.
#[derive(Clone)]
pub(crate) struct Channel {
    sender: broadcast::Sender<Arc<Chunk>>,
    /// The number the next metric sent gets. Held while sending, so chunks
    /// go out in number order.
    next: Arc<Mutex<u64>>,
    /// The same number, readable without the lock.
    sent: Arc<AtomicU64>,
    loads: Arc<[Arc<Load>]>,
}

impl Channel {
    /// A channel paced to the uploaders with these loads.
    pub(crate) fn new(loads: impl IntoIterator<Item = Arc<Load>>) -> Self {
        Self {
            sender: broadcast::channel(CAPACITY).0,
            next: Arc::default(),
            sent: Arc::default(),
            loads: loads.into_iter().collect(),
        }
    }

    pub(crate) fn subscribe(&self) -> Receiver {
        self.sender.subscribe()
    }

    /// Send `metrics` in chunks, waiting before each until the uploaders can
    /// take it. Returns how many were sent.
    pub(crate) async fn send<I>(&self, metrics: I) -> usize
    where
        I: IntoIterator<Item = Metric>,
        I::IntoIter: Send,
    {
        let mut metrics = metrics.into_iter();
        let mut sent = 0;
        loop {
            let chunk: Vec<Arc<Metric>> = metrics.by_ref().take(CHUNK).map(Arc::new).collect();
            if chunk.is_empty() {
                return sent;
            }
            self.ready().await;
            sent += chunk.len();
            self.send_now(chunk);
        }
    }

    fn send_now(&self, metrics: Vec<Arc<Metric>>) {
        let mut next = self
            .next
            .lock()
            .expect("channel lock is never held across a panic");
        let first = *next;
        *next += metrics.len() as u64;
        self.sent.store(*next, Ordering::Relaxed);
        // With no uploader subscribed there's no one to send to.
        let _ = self.sender.send(Arc::new(Chunk { first, metrics }));
    }

    /// Wait until no healthy uploader is past its high-water mark.
    async fn ready(&self) {
        loop {
            let Some(load) = self
                .loads
                .iter()
                .find(|load| load.holding_back(self.sent.load(Ordering::Relaxed)))
            else {
                return;
            };
            let notified = load.notify.notified();
            tokio::pin!(notified);
            // Registered before looking again, so a wakeup in between isn't missed.
            notified.as_mut().enable();
            if load.holding_back(self.sent.load(Ordering::Relaxed)) {
                let _ = tokio::time::timeout(RECHECK, notified).await;
            }
        }
    }
}

/// How far behind one uploader is, as the receivers see it.
pub(crate) struct Load {
    /// The number of the next metric the uploader will read from the channel.
    read: AtomicU64,
    /// Metrics read and waiting to be sent.
    queued: AtomicUsize,
    high_water: AtomicUsize,
    healthy: AtomicBool,
    /// When the send in flight started, in milliseconds since `epoch`, plus one.
    /// Zero while nothing is in flight.
    sending_since: AtomicU64,
    epoch: Instant,
    notify: Notify,
}

impl Load {
    pub(crate) fn new(buffer: usize) -> Self {
        let load = Self {
            read: AtomicU64::new(0),
            queued: AtomicUsize::new(0),
            high_water: AtomicUsize::new(0),
            healthy: AtomicBool::new(true),
            sending_since: AtomicU64::new(0),
            epoch: Instant::now(),
            notify: Notify::new(),
        };
        load.set_buffer(buffer);
        load
    }

    /// Receivers wait once the queue is half full, leaving the other half for
    /// what's already on its way.
    pub(crate) fn set_buffer(&self, buffer: usize) {
        self.high_water
            .store((buffer / 2).max(1), Ordering::Relaxed);
        self.notify.notify_waiters();
    }

    /// The uploader has read up to metric `read` and holds `queued` unsent.
    pub(crate) fn set_progress(&self, read: u64, queued: usize) {
        self.read.store(read, Ordering::Relaxed);
        self.queued.store(queued, Ordering::Relaxed);
        self.notify.notify_waiters();
    }

    pub(crate) fn set_healthy(&self, healthy: bool) {
        let was = self.healthy.swap(healthy, Ordering::Relaxed);
        if was && !healthy {
            self.notify.notify_waiters();
        }
    }

    pub(crate) fn set_sending(&self, sending: bool) {
        let since = if sending { self.millis() + 1 } else { 0 };
        self.sending_since.store(since, Ordering::Relaxed);
    }

    /// The uploader has stopped: never wait for it again.
    pub(crate) fn close(&self) {
        self.set_healthy(false);
        self.notify.notify_waiters();
    }

    /// Whether receivers should wait, with `sent` metrics sent so far. What's
    /// sent but not yet read counts as queued: a burst can outrun the uploader.
    fn holding_back(&self, sent: u64) -> bool {
        let unread = sent.saturating_sub(self.read.load(Ordering::Relaxed));
        let behind = usize::try_from(unread)
            .unwrap_or(usize::MAX)
            .saturating_add(self.queued.load(Ordering::Relaxed));
        self.healthy.load(Ordering::Relaxed)
            && behind >= self.high_water.load(Ordering::Relaxed)
            && !self.stalled()
    }

    fn stalled(&self) -> bool {
        let since = self.sending_since.load(Ordering::Relaxed);
        let stall = u64::try_from(STALL.as_millis()).unwrap_or(u64::MAX);
        since != 0 && self.millis().saturating_sub(since - 1) > stall
    }

    fn millis(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(n: usize) -> Vec<Metric> {
        (0..n)
            .map(|i| Metric {
                path: format!("m{i}"),
                ..Metric::default()
            })
            .collect()
    }

    #[tokio::test]
    async fn sends_in_numbered_chunks() {
        let channel = Channel::new([]);
        let mut rx = channel.subscribe();
        assert_eq!(channel.send(metrics(CHUNK + 1)).await, CHUNK + 1);
        let first = rx.recv().await.expect("first chunk");
        let second = rx.recv().await.expect("second chunk");
        assert_eq!((first.first, first.metrics.len()), (0, CHUNK));
        assert_eq!((second.first, second.metrics.len()), (CHUNK as u64, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn waits_for_a_healthy_uploader_to_catch_up() {
        let load = Arc::new(Load::new(4));
        let channel = Channel::new([Arc::clone(&load)]);
        load.set_progress(0, 2);
        let send = tokio::spawn({
            let channel = channel.clone();
            async move { channel.send(metrics(1)).await }
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!send.is_finished(), "held back while the queue is full");
        load.set_progress(0, 0);
        assert_eq!(send.await.expect("send task"), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn does_not_wait_for_a_failing_or_stalled_uploader() {
        let load = Arc::new(Load::new(4));
        let channel = Channel::new([Arc::clone(&load)]);
        load.set_progress(0, 2);
        load.set_healthy(false);
        assert_eq!(channel.send(metrics(1)).await, 1);

        load.set_healthy(true);
        load.set_sending(true);
        let started = Instant::now();
        assert_eq!(channel.send(metrics(1)).await, 1);
        assert!(started.elapsed() > STALL, "waited until the send stalled");
    }
}

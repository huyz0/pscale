//! Pipes to the parts of transactions on other nodes: each is a channel.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::task::{Context, Waker};

use bytes::Bytes;
use pscale_rpc::{Channel, Network};
use pscale_store::{Later, Pipe};

use crate::links::fragments;

/// The longest message: a chunk of a scan or some rows, with the largest row behind them.
const MAX: usize = 4 << 20;

/// The most messages that wait for the other end to have room.
const WAITING: usize = 4_096;
/// And their bytes: twice the longest message.
const WAITING_BYTES: usize = 2 * MAX;

/// Messages that wait for room, and their bytes.
#[derive(Default)]
struct Backlog(Mutex<(usize, usize)>);

impl Backlog {
    /// One more, of `len` bytes; whether there may be so many.
    fn add(&self, len: usize) -> bool {
        let mut b = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *b = (b.0 + 1, b.1 + len);
        b.0 <= WAITING && b.1 <= WAITING_BYTES
    }

    fn sent(&self, len: usize) {
        let mut b = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *b = (b.0 - 1, b.1 - len);
    }
}

/// One end.
pub(crate) struct Line {
    channel: Arc<Channel>,
    waiting: Arc<Backlog>,
    /// How many this node sent to parts of transactions, on all its lines.
    sent: Arc<AtomicU64>,
    /// The node at the other end, if this one opened it, and how to reach it otherwise.
    to: Option<(u64, Weak<Network>)>,
}

impl Line {
    pub(crate) fn new(channel: Channel, sent: Arc<AtomicU64>) -> Self {
        Line {
            channel: Arc::new(channel),
            waiting: Arc::default(),
            sent,
            to: None,
        }
    }

    /// The same to `node`, for whom others may be opened.
    pub(crate) fn to(mut self, node: u64, network: &Weak<Network>) -> Self {
        self.to = Some((node, Weak::clone(network)));
        self
    }
}

impl Pipe for Line {
    fn knows(&self) -> Later<'_, u32> {
        Box::pin(async {
            let note = self.channel.note();
            if let Some(known) = note.get() {
                return *known;
            }
            let another = || {
                let (node, network) = self.to.as_ref()?;
                network.upgrade()?.open(*node)
            };
            let Some(another) = another() else {
                return 0;
            };
            // Silence is no answer for good: the node may only be slow.
            match fragments(another).await {
                Some(known) => *note.get_or_init(|| known),
                None => 0,
            }
        })
    }

    fn send(&self, message: Vec<u8>) {
        self.sent.fetch_add(1, Relaxed);
        let (channel, len) = (Arc::clone(&self.channel), message.len());
        let mut sent = Box::pin(async move {
            // Whoever waits for an answer finds out.
            let _ = channel.send(&message).await;
        });
        // Nearly always there is room. Else it goes on by itself: those that wait for room go out
        // in the order in which each was first tried.
        let mut once = Context::from_waker(Waker::noop());
        if sent.as_mut().poll(&mut once).is_pending() {
            if !self.waiting.add(len) {
                // The other end takes nothing: with a message left out, nothing may follow.
                self.channel.finish();
            }
            let waiting = Arc::clone(&self.waiting);
            tokio::spawn(async move {
                sent.await;
                waiting.sent(len);
            });
        }
    }

    fn recv(&self) -> Later<'_, Option<Bytes>> {
        Box::pin(async { self.channel.recv(MAX).await.ok().flatten() })
    }

    fn leave_later(&self) {
        self.channel.leave_later();
    }

    fn has_news(&self) -> bool {
        self.channel.has_news()
    }
}

#[cfg(test)]
#[path = "../../rpc/tests/common/mod.rs"]
pub(crate) mod common;

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    use pscale_rpc::{Handler, NodeId, Settings};

    use super::common::{Pipes, ms, run, start};
    use super::*;

    /// Reads nothing until it is told to, and then counts what comes.
    #[derive(Clone, Default)]
    struct Deaf {
        hears: Arc<tokio::sync::Notify>,
        got: Arc<Mutex<(usize, usize)>>,
    }

    impl Handler for Deaf {
        fn message(&self, _: NodeId, _: Bytes) {}

        fn channel(&self, _: NodeId, c: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            let deaf = self.clone();
            Box::pin(async move {
                deaf.hears.notified().await;
                while let Ok(Some(m)) = c.recv(MAX).await {
                    let mut got = deaf.got.lock().unwrap();
                    *got = (got.0 + 1, got.1 + m.len());
                }
            })
        }
    }

    /// Sends `n` messages of `len` bytes to a node that reads none before all are sent; how many
    /// it gets then.
    fn got_of(n: usize, len: usize) -> usize {
        got_of_each(1, n, len)
    }

    /// The same `rounds` times, each once the one before has arrived.
    fn got_of_each(rounds: usize, n: usize, len: usize) -> usize {
        run(async {
            let pipes = Pipes::default();
            let deaf = Deaf::default();
            let _b = start(2, &pipes, &[1], Settings::default(), Arc::new(deaf.clone()));
            let quiet = Arc::new(Deaf::default());
            let a = start(1, &pipes, &[2], Settings::default(), quiet);
            while !a.is_connected(2) {
                ms(1).await;
            }
            let line = Line::new(a.open(2).unwrap(), Arc::default());
            for _ in 0..rounds {
                for _ in 0..n {
                    line.send(vec![7; len]);
                }
                deaf.hears.notify_one();
                ms(1_000).await;
            }
            let (got, bytes) = *deaf.got.lock().unwrap();
            assert_eq!(bytes, got * len);
            got
        })
    }

    #[test]
    fn what_waits_for_room_is_bounded() {
        assert_eq!(got_of(7, 1 << 20), 7);
        assert!(got_of(40, 1 << 20) < 12);
        assert_eq!(got_of(4_000, 1_000), 4_000);
        assert!(got_of(8_000, 1_000) < 8_000);
    }

    #[test]
    fn what_was_sent_waits_no_more() {
        assert_eq!(got_of_each(4, 7, 1 << 20), 28);
        assert_eq!(got_of_each(4, 4_000, 1_000), 16_000);
    }

    #[test]
    fn what_was_sent_makes_room_for_as_much_and_no_more() {
        let b = Backlog::default();
        assert!(b.add(3 << 20) && b.add(4 << 20));
        b.sent(3 << 20);
        assert!(b.add(4 << 20));
        assert!(!b.add(1));
    }
}

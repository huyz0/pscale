//! Pipes between the nodes for the parts of transactions, in virtual time. They keep order and lose
//! nothing until they break.
//!
//! Nothing wakes who waits for a message: the world's steps ask every future again.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};
use std::task::Poll;

use bytes::Bytes;
use pscale_raft::NodeId;
use pscale_store::{Later, Pipe};

use super::Time;

/// The two ends' queues, by who is to read them.
struct Line {
    nodes: [NodeId; 2],
    time: Time,
    queues: [Mutex<VecDeque<(u64, Bytes)>>; 2],
    dropped: [AtomicBool; 2],
    broken: AtomicBool,
}

/// One end.
pub struct End {
    line: Arc<Line>,
    /// Which of the two reads here.
    me: usize,
    /// How long a message takes, in milliseconds.
    takes: u64,
    /// And how much longer now.
    slower: Arc<AtomicU64>,
    left_later: Arc<AtomicU64>,
    served: Arc<AtomicU64>,
    sent: Arc<AtomicU64>,
    knows: u32,
}

impl Pipe for End {
    fn knows(&self) -> Later<'_, u32> {
        Box::pin(std::future::ready(self.knows))
    }

    fn leave_later(&self) {
        self.left_later.fetch_add(1, Relaxed);
    }

    fn send(&self, message: Vec<u8>) {
        self.sent.fetch_add(1, Relaxed);
        let due = self.line.time.ms() + self.takes + self.slower.load(Relaxed);
        let mut to = self.line.queues[1 - self.me].lock().unwrap();
        to.push_back((due, message.into()));
    }

    fn recv(&self) -> Later<'_, Option<Bytes>> {
        Box::pin(std::future::poll_fn(|_| {
            let l = &self.line;
            if l.broken.load(Relaxed) {
                return Poll::Ready(None);
            }
            let mut mine = l.queues[self.me].lock().unwrap();
            match mine.front() {
                Some((due, _)) if *due <= l.time.ms() => Poll::Ready(mine.pop_front().map(|m| m.1)),
                Some(_) => Poll::Pending,
                None if l.dropped[1 - self.me].load(Relaxed) => Poll::Ready(None),
                None => Poll::Pending,
            }
        }))
    }

    fn has_news(&self) -> bool {
        let l = &self.line;
        let mine = l.queues[self.me].lock().unwrap();
        l.dropped[1 - self.me].load(Relaxed) || mine.front().is_some_and(|m| m.0 <= l.time.ms())
    }
}

impl Drop for End {
    fn drop(&mut self) {
        let dropped = &self.line.dropped;
        dropped[self.me].store(true, Relaxed);
        if self.me == 1 && !dropped[0].load(Relaxed) {
            self.served.fetch_add(1, Relaxed);
        }
    }
}

/// All of a world's.
#[derive(Default)]
pub struct Pipes {
    lines: Vec<Weak<Line>>,
    /// Ends that the node at them has not taken yet.
    pub new: Vec<(NodeId, End)>,
    /// How many were opened.
    pub opened: u64,
    /// How many of them nobody waits for to be closed.
    pub left_later: Arc<AtomicU64>,
    /// How many the node that serves them left first.
    pub served: Arc<AtomicU64>,
    /// How many messages went, both ways.
    pub sent: Arc<AtomicU64>,
    /// Which fragments all nodes know.
    pub knows: u32,
    /// How many milliseconds longer all of them take for now.
    pub slower: Arc<AtomicU64>,
}

impl Pipes {
    /// A pipe from `from` to `to`, whose other end lies in [`Pipes::new`].
    pub fn open(&mut self, from: NodeId, to: NodeId, time: &Time, takes: u64) -> End {
        let line = Arc::new(Line {
            nodes: [from, to],
            time: time.clone(),
            queues: Default::default(),
            dropped: Default::default(),
            broken: AtomicBool::new(false),
        });
        self.lines.retain(|l| l.strong_count() > 0);
        self.lines.push(Arc::downgrade(&line));
        self.opened += 1;
        let end = |me| End {
            line: Arc::clone(&line),
            me,
            takes,
            slower: Arc::clone(&self.slower),
            left_later: Arc::clone(&self.left_later),
            served: Arc::clone(&self.served),
            sent: Arc::clone(&self.sent),
            knows: self.knows,
        };
        self.new.push((to, end(1)));
        end(0)
    }

    /// Breaks those of the nodes that `which` says.
    pub fn cut(&mut self, which: impl Fn(NodeId) -> bool) {
        for l in self.lines.iter().filter_map(Weak::upgrade) {
            if l.nodes.into_iter().any(&which) {
                l.broken.store(true, Relaxed);
            }
        }
    }
}

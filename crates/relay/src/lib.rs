//! Clients connected to any node of a cluster (decision OQ-69).
//!
//! A session runs where its database's data is served. The node a client reached asks who it is,
//! then runs the session itself or passes the client's bytes on to the node that does, over a channel of
//! `pscale-rpc`. It keeps what the session would take along, its settings and prepared
//! statements, so when another node comes to serve the data the session goes on there.
//!
//! What was under way when the session's node was lost fails with `08007`: it may have been done. It is
//! never sent again. A node that lives but serves the data no longer finishes what it began, and hands
//! back what it had not.
//!
//! [`Relay::serve`] is the client's side, [`Relay::host`] the session's.

mod client;
mod front;
mod host;
mod line;
mod link;
mod said;
mod track;

use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pscale_rpc::{Channel, Lane, NodeId};
use pscale_wire::budget::MemoryBudget;
use pscale_wire::startup::Startup;
use pscale_wire::{CancelFlag, DEFAULT_MESSAGE_BUDGET, Service};
use tokio::runtime::Handle;

pub use host::MAX as MAX_FIRST;
pub use line::Line;
use said::Hello;
pub use said::KINDS;

/// The nodes a session may run at.
pub trait Nodes: Send + Sync + 'static {
    /// What tells where a database's data is, which never changes.
    type Home: Clone + Send + Sync + 'static;
    /// Where `database` is, none if that cannot be told now. It may ask others, but not for long. For
    /// a database that nobody has, anything that leads to a node whose service says so.
    fn find(&self, database: &str) -> impl Future<Output = Option<Self::Home>> + Send;
    /// The node that serves `home`, none if that cannot be told now. It may ask, too.
    fn serving(&self, home: &Self::Home) -> impl Future<Output = Option<NodeId>> + Send;
    /// Whether the client that began with `startup` wants to be refused by a node that does not serve its
    /// database, for it to try the next it knows, rather than to be passed on.
    fn wants_direct(&self, _startup: &Startup) -> bool {
        false
    }
    /// Whether that is still `node`, as far as this one knows.
    fn is_still(&self, home: &Self::Home, node: NodeId) -> bool;
    /// A channel to `node`, if it is reached.
    fn open(&self, node: NodeId) -> Option<Channel>;
    /// The runtime on which client `pid` is passed on to other nodes, and the lane for that. None: where
    /// it is served.
    fn lane(&self, _pid: u32) -> Option<(Handle, Lane)> {
        None
    }
    /// A channel to `node` in `lane`, if it is reached by that; [`open`](Self::open) is tried next.
    fn open_in(&self, _lane: Lane, _node: NodeId) -> Option<Channel> {
        None
    }
}

/// How clients are served.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// How long a client waits for a node that serves its database. 30 s: a lost leader is replaced
    /// within 5 s, a lost quorum within some 12.
    pub wait: Duration,
    /// Bytes of large messages that all connections together may hold.
    pub message_budget: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            wait: Duration::from_secs(30),
            message_budget: DEFAULT_MESSAGE_BUDGET,
        }
    }
}

/// The bits of a process id that number a node's sessions; those above tell the node.
const COUNTER: u32 = 21;
/// The most nodes a cluster has: a process id is positive.
pub const MAX_NODES: usize = 1 << (31 - COUNTER);
/// A `CancelRequest` that another node does not take in this long is dropped, as one may be.
const CANCEL_WAIT: Duration = Duration::from_secs(5);

/// Where a session is that this node knows of.
#[derive(Clone, Debug)]
enum Place {
    Here(CancelFlag),
    At(NodeId),
}

/// A session this node knows of.
#[derive(Debug)]
struct Known {
    key: u32,
    place: Place,
}

/// The sessions of one side: of the clients this node holds, or that it runs for others.
type Sessions = Mutex<BTreeMap<u32, Known>>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One node's part in serving clients.
pub struct Relay<S: Service, N: Nodes> {
    me: NodeId,
    /// All nodes in the order of their ids, which every node knows alike.
    all: Vec<NodeId>,
    svc: Arc<S>,
    nodes: N,
    settings: Settings,
    budget: Arc<MemoryBudget>,
    next: AtomicU32,
    clients: Sessions,
    hosted: Sessions,
}

impl<S: Service, N: Nodes> Relay<S, N> {
    /// Node `me` of `all`, whose sessions are `svc`'s.
    ///
    /// # Panics
    ///
    /// If `me` is not among them, or they are more than [`MAX_NODES`].
    pub fn new(
        me: NodeId,
        mut all: Vec<NodeId>,
        svc: Arc<S>,
        nodes: N,
        settings: Settings,
    ) -> Self {
        all.sort_unstable();
        assert!(all.len() <= MAX_NODES && all.contains(&me), "{all:?}");
        Relay {
            me,
            all,
            svc,
            nodes,
            budget: Arc::new(MemoryBudget::new(settings.message_budget)),
            settings,
            next: AtomicU32::new(1),
            clients: Sessions::default(),
            hosted: Sessions::default(),
        }
    }

    /// Clients whose connection has not ended.
    pub fn clients(&self) -> usize {
        lock(&self.clients).len()
    }

    /// Sessions that run here for clients of other nodes.
    pub fn hosted(&self) -> usize {
        lock(&self.hosted).len()
    }

    /// Lists a new client under a process id that no other session of the cluster has.
    fn admit(&self, key: u32, flag: &CancelFlag) -> io::Result<u32> {
        let at = self.all.partition_point(|n| *n < self.me) as u32;
        let mut clients = lock(&self.clients);
        let free = free_pid(at, &self.next, |pid| clients.contains_key(&pid));
        let pid = free.ok_or_else(|| io::Error::other("no process id is free"))?;
        let place = Place::Here(flag.clone());
        clients.insert(pid, Known { key, place });
        Ok(pid)
    }

    /// Says where client `pid`'s session is now.
    fn place(&self, pid: u32, place: Place) {
        if let Some(k) = lock(&self.clients).get_mut(&pid) {
            k.place = place;
        }
    }

    /// Cancels what session `pid` runs, wherever that is.
    async fn cancel(&self, pid: u32, key: u32) {
        let place = |all: &Sessions| {
            let all = lock(all);
            let known = all.get(&pid).filter(|k| k.key == key);
            known.map(|k| k.place.clone())
        };
        let (to, find) = match place(&self.clients).or_else(|| place(&self.hosted)) {
            Some(Place::Here(flag)) => return flag.cancel(),
            Some(Place::At(n)) => (n, false),
            // Whoever holds the client knows more.
            None => match self.all.get((pid >> COUNTER) as usize) {
                Some(n) if *n != self.me => (*n, true),
                _ => return,
            },
        };
        self.ask(to, Hello::Cancel { pid, key, find }).await;
    }

    async fn ask(&self, to: NodeId, cancel: Hello) {
        let Some(channel) = self.nodes.open(to) else {
            return;
        };
        let asked = async {
            if channel.send(&cancel.encode()).await.is_ok() {
                channel.finish();
                channel.gone().await;
            }
        };
        let _ = tokio::time::timeout(CANCEL_WAIT, asked).await;
    }
}

/// The next process id of the node at `at` that no session has.
fn free_pid(at: u32, next: &AtomicU32, is_taken: impl Fn(u32) -> bool) -> Option<u32> {
    let ids = (0..1 << COUNTER).map(|_| {
        let n = next.fetch_add(1, Ordering::Relaxed) % (1 << COUNTER);
        at << COUNTER | n
    });
    // Zero is no process.
    ids.filter(|pid| *pid != 0).find(|pid| !is_taken(*pid))
}

/// Runs `f` when dropped.
struct Finally<F: FnMut()>(F);

impl<F: FnMut()> Drop for Finally<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_id_is_a_free_one_of_its_node() {
        let last = (1 << COUNTER) - 1;
        let node = 3 << COUNTER;
        for (at, next, taken, pid) in [
            (3, 5, vec![], Some(node | 5)),
            (3, 5, vec![node | 5, node | 6], Some(node | 7)),
            // The numbers begin again, but for the one that is no process.
            (3, last, vec![node | last], Some(node)),
            (0, last, vec![last], Some(1)),
            // The counter itself begins again.
            (3, u32::MAX, vec![node | last], Some(node)),
        ] {
            let next = AtomicU32::new(next);
            assert_eq!(
                free_pid(at, &next, |p| taken.contains(&p)),
                pid,
                "{taken:?}"
            );
        }
        assert_eq!(free_pid(3, &AtomicU32::new(1), |_| true), None);
        let highest = free_pid(MAX_NODES as u32 - 1, &AtomicU32::new(last), |_| false);
        assert_eq!(highest, Some(i32::MAX as u32));
    }
}

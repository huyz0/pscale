//! Stores of several nodes on simulated disks and links, in virtual time.

#![allow(dead_code)]

pub mod pipes;

use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use pipes::Pipes;
use pscale_raft::NodeId;
use pscale_sim::{Clock, Entropy, SimTime};
use pscale_store::{
    Cluster, FileSettings, GroupSettings, Keys, Later, Peers, Pipe, Settings, Store, StoreError,
};
use pscale_txlog::GroupId;
use pscale_txn::Layout;

use crate::cell::Cell;
use crate::common::{Disk, Seeded};

const MS: u64 = 1_000_000;
/// The wall's clock at the start: far from the machines' uptime.
const WALL: u64 = 1_700_000_000_000 * MS;

/// The time of every node.
#[derive(Clone, Default)]
pub struct Time(Arc<AtomicU64>);

impl Time {
    pub fn ms(&self) -> u64 {
        self.0.load(Ordering::Relaxed) / MS
    }
}

/// How long a machine has run.
pub struct Uptime(pub Time, pub Arc<AtomicU64>);

impl Clock for Uptime {
    fn now(&self) -> SimTime {
        let lost = self.1.load(Ordering::Relaxed);
        SimTime::from_nanos(self.0.0.load(Ordering::Relaxed) - lost)
    }
}

/// What a machine takes the time to be.
struct Wall(Time, u64);

impl Clock for Wall {
    fn now(&self) -> SimTime {
        SimTime::from_nanos(WALL + self.1 + self.0.0.load(Ordering::Relaxed))
    }
}

/// The links: they delay, lose and turn round what they carry.
#[derive(Default)]
pub struct Net {
    due: BTreeMap<(u64, u64), (NodeId, NodeId, Bytes)>,
    sent: u64,
    /// Nodes that nobody hears and that hear nobody.
    pub alone: BTreeSet<NodeId>,
    /// Nodes that lose the messages of the log and nothing else: parts of transactions go on.
    pub deaf: BTreeSet<NodeId>,
    /// The share of messages lost.
    pub loss: f64,
    /// The longest a message takes, in milliseconds.
    pub delay: u64,
    /// Messages from group to group so far.
    pub across: u64,
    /// Those of them that waited for a tick.
    pub late: u64,
    pub pipes: Pipes,
}

impl Net {
    /// Loses what is on its way.
    pub fn clear(&mut self) {
        self.due.clear();
    }

    /// What is on its way between two nodes.
    pub fn take(&mut self, from: NodeId, to: NodeId) -> Vec<Bytes> {
        let ours = self.due.extract_if(.., |_, m| (m.0, m.1) == (from, to));
        ours.map(|(_, m)| m.2).collect()
    }
}

struct Link {
    from: NodeId,
    nodes: Vec<NodeId>,
    time: Time,
    net: Arc<Mutex<Net>>,
    rng: Mutex<Entropy>,
    /// What waits for a push.
    late: Mutex<Vec<(NodeId, Vec<u8>)>>,
}

impl Peers for Link {
    fn send(&self, to: NodeId, message: &[u8]) {
        let mut n = self.net.lock().unwrap();
        let mut rng = self.rng.lock().unwrap();
        n.across += u64::from(message[0] == 0xff);
        if rng.chance(n.loss) {
            return;
        }
        n.sent += 1;
        let at = (self.time.ms() + 1 + rng.below(n.delay + 1), n.sent);
        n.due
            .insert(at, (self.from, to, Bytes::copy_from_slice(message)));
    }

    fn send_later(&self, to: NodeId, message: &[u8]) {
        self.net.lock().unwrap().late += 1;
        self.late.lock().unwrap().push((to, message.to_vec()));
    }

    fn push(&self) {
        let late = std::mem::take(&mut *self.late.lock().unwrap());
        late.iter().for_each(|(to, m)| self.send(*to, m));
    }

    fn tell(&self, _: GroupId, message: &[u8]) {
        // Every node has every group here.
        self.tell_all(message);
    }

    fn tell_all(&self, message: &[u8]) {
        let others = self.nodes.iter().filter(|n| **n != self.from);
        others.for_each(|n| self.send(*n, message));
    }

    fn open(&self, to: Option<NodeId>, _: GroupId) -> Later<'_, Option<Box<dyn Pipe>>> {
        let end = to.map(|to| self.pipe(to));
        Box::pin(std::future::ready(end))
    }
}

impl Link {
    fn pipe(&self, to: NodeId) -> Box<dyn Pipe> {
        let mut n = self.net.lock().unwrap();
        let takes = 1 + self.rng.lock().unwrap().below(n.delay + 1);
        let end = n.pipes.open(self.from, to, &self.time, takes);
        Box::new(end)
    }
}

type Serves = Pin<Box<dyn Future<Output = ()>>>;

/// One machine.
pub struct Machine {
    pub disk: Disk,
    /// The process, while it runs.
    pub store: Option<Store>,
    /// It is held up until then: it neither ticks nor hears.
    pub held_until: u64,
    lives: u64,
    /// How far its clock is before the time, in nanoseconds.
    pub ahead: u64,
    /// How much of the time its uptime has missed, in nanoseconds.
    pub lost: Arc<AtomicU64>,
    /// Its uptime stands still.
    pub stands: bool,
    /// Parts of other nodes' transactions.
    /// The parts of others' transactions, and from when on each goes on.
    serves: Vec<(u64, Serves)>,
}

pub struct World {
    pub time: Time,
    pub net: Arc<Mutex<Net>>,
    pub nodes: BTreeMap<NodeId, Machine>,
    pub groups: Vec<GroupSettings>,
    pub settings: Settings,
    pub rng: Entropy,
    /// The object store, if they have one.
    pub cell: Option<Cell>,
}

impl World {
    /// Machines `1..=n`, each a voter of every one of `groups`, none started.
    pub fn new(seed: u64, n: u64, groups: u64) -> Self {
        let machine = |id| {
            let m = Machine {
                disk: Disk::default(),
                store: None,
                held_until: 0,
                lives: 0,
                ahead: 0,
                lost: Arc::default(),
                stands: false,
                serves: Vec::new(),
            };
            (id, m)
        };
        let group = |id| GroupSettings {
            id,
            voters: (1..=n).collect(),
            files: None,
        };
        let net = Net {
            delay: 2,
            ..Net::default()
        };
        Self {
            time: Time::default(),
            net: Arc::new(Mutex::new(net)),
            nodes: (1..=n).map(machine).collect(),
            groups: (1..=groups).map(group).collect(),
            settings: Settings::default(),
            rng: Entropy::new(seed),
            cell: None,
        }
    }

    pub fn start(&mut self, id: NodeId) {
        let link = Link {
            from: id,
            nodes: self.nodes.keys().copied().collect(),
            time: self.time.clone(),
            net: self.net.clone(),
            rng: Mutex::new(self.rng.fork()),
            late: Mutex::default(),
        };
        let cluster = Cluster {
            node: id,
            uptime: Box::new(Uptime(self.time.clone(), self.nodes[&id].lost.clone())),
            peers: Arc::new(link),
        };
        let m = self.nodes.get_mut(&id).unwrap();
        m.lives += 1;
        let mut settings = self.settings.clone();
        settings.seed = self.rng.next_u64();
        let keys = Keys::new(Seeded(self.rng.fork()));
        let mut groups = self.groups.clone();
        if let Some(cell) = &mut self.cell {
            for g in &mut groups {
                g.files = Some(FileSettings {
                    shared: cell.shared(id),
                    layout: Layout::one(70 + g.id),
                });
            }
        }
        let s = Store::join(
            m.disk.clone(),
            keys,
            Wall(self.time.clone(), m.ahead),
            settings,
            groups,
            cluster,
        );
        m.store = Some(s.unwrap());
        m.held_until = 0;
    }

    pub fn start_all(&mut self) {
        let all: Vec<_> = self.nodes.keys().copied().collect();
        all.into_iter().for_each(|id| self.start(id));
    }

    /// The machine loses power. The caller lets go of the store's transactions first.
    pub fn crash(&mut self, id: NodeId) {
        let m = self.nodes.get_mut(&id).unwrap();
        m.serves.clear();
        m.store = None;
        self.net.lock().unwrap().pipes.cut(|n| n == id);
        m.disk.crash(&mut self.rng);
    }

    /// Whether the machine's process runs and is not held up.
    pub fn is_up(&self, id: NodeId) -> bool {
        let m = &self.nodes[&id];
        m.store.is_some() && m.held_until <= self.time.ms()
    }

    pub fn store(&self, id: NodeId, group: GroupId) -> Store {
        let s = self.nodes[&id].store.as_ref().expect("a running node");
        s.group(group).expect("one of its groups")
    }

    /// Who serves `group`.
    pub fn serving(&self, group: GroupId) -> Vec<NodeId> {
        let up = self.nodes.keys().filter(|&&id| self.is_up(id));
        up.filter(|&&id| self.store(id, group).serves())
            .copied()
            .collect()
    }

    /// One millisecond: what is due arrives, and clocks tick. A store that stopped is left there.
    pub fn step(&mut self) {
        self.time.0.fetch_add(MS, Ordering::Relaxed);
        for m in self.nodes.values().filter(|m| m.stands) {
            m.lost.fetch_add(MS, Ordering::Relaxed);
        }
        let now = self.time.ms();
        let due = {
            let mut n = self.net.lock().unwrap();
            let later = n.due.split_off(&(now + 1, 0));
            std::mem::replace(&mut n.due, later)
        };
        for (at, (from, to, bytes)) in due {
            let m = &self.nodes[&to];
            if m.held_until > now {
                // It lies in the machine's buffers.
                let at = (m.held_until + 1, at.1);
                self.net.lock().unwrap().due.insert(at, (from, to, bytes));
                continue;
            }
            let cut = |n: &Net| {
                [from, to]
                    .iter()
                    .any(|id| n.alone.contains(id) || n.deaf.contains(id))
            };
            if let Some(s) = &m.store
                && !cut(&self.net.lock().unwrap())
            {
                s.receive(from, bytes).unwrap();
            }
        }
        self.serve_parts(now);
        for (id, m) in &self.nodes {
            // Not all at the same moment.
            if m.held_until <= now
                && (now + id * 3).is_multiple_of(10)
                && let Some(s) = &m.store
            {
                match s.tick() {
                    Ok(()) | Err(StoreError::Stopped) => {}
                    Err(e) => panic!("{e}"),
                }
            }
        }
    }

    /// Lets the nodes go on with the parts of others' transactions.
    fn serve_parts(&mut self, now: u64) {
        let new = {
            let mut n = self.net.lock().unwrap();
            let alone = std::mem::take(&mut n.alone);
            n.pipes.cut(|id| alone.contains(&id));
            n.alone = alone;
            std::mem::take(&mut n.pipes.new)
        };
        for (to, end) in new {
            let m = self.nodes.get_mut(&to).unwrap();
            if let Some(s) = m.store.clone() {
                let serve = async move {
                    if let Some(first) = end.recv().await {
                        s.serve_part(first, end).await;
                    }
                };
                m.serves.push((now, Box::pin(serve)));
            }
        }
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        for m in self.nodes.values_mut().filter(|m| m.held_until <= now) {
            m.serves
                .retain_mut(|(from, f)| *from > now || f.as_mut().poll(&mut cx).is_pending());
        }
    }

    /// The parts that are served now get no thread to go on with for so many milliseconds.
    pub fn starve_parts(&mut self, ms: u64) {
        let from = self.time.ms() + ms;
        let all = self.nodes.values_mut().flat_map(|m| &mut m.serves);
        all.for_each(|s| s.0 = from);
    }

    /// Steps until `f` is done.
    pub async fn until<T>(&mut self, f: impl Future<Output = T>) -> T {
        let mut f = std::pin::pin!(f);
        for _ in 0..60_000 {
            tokio::select! {
                biased;
                r = &mut f => return r,
                () = tokio::task::yield_now() => self.step(),
            }
        }
        panic!("it waits for ever");
    }

    pub fn run(&mut self, for_: Duration) {
        (0..for_.as_millis()).for_each(|_| self.step());
    }

    /// Steps until one node serves `group`, and says which.
    pub fn elect(&mut self, group: GroupId) -> NodeId {
        for _ in 0..30_000 {
            if let [id] = self.serving(group)[..] {
                return id;
            }
            self.step();
        }
        panic!("nobody serves group {group}");
    }
}

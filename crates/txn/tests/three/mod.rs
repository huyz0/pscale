//! Three hand-driven txlog nodes, each with a replica, for the scripted leadership tests.

#![allow(dead_code, unused_imports)]

#[path = "../../../txlog/tests/common/keys.rs"]
#[allow(dead_code)]
pub mod keys;

pub use std::collections::BTreeSet;

pub use keys::{SealLog, TestCiphers};
use pscale_clock::Bounds;
pub use pscale_raft::{Config, Index, Membership, NodeId, ProposeError, Role, Term};
pub use pscale_sim::{Entropy, SimDisk, SimTime};
pub use pscale_txlog::{
    Applied, Batch, ConfigRequest, Dropped, GroupId, Host, Node, SealError, Settings,
};
pub use pscale_txn::{BeginOptions, Commit, Isolation, RecordError, Replica, Step, TxnError};

pub const G: GroupId = 7;
/// Every key's database: spread over groups where the test says so.
pub(crate) use crate::DB;

pub fn key(k: u8) -> [u8; 9] {
    let mut b = [0u8; 9];
    b[..8].copy_from_slice(&DB.to_be_bytes());
    b[8] = k;
    b
}

#[derive(Default)]
pub struct Hx {
    pub sent: Vec<(NodeId, Batch)>,
    pub sync: bool,
    pub parked: Vec<(Index, u64)>,
    /// The newest applied record of the storage path.
    pub record: Vec<u8>,
}

impl Host for Hx {
    fn send(&mut self, to: NodeId, batch: Batch) {
        self.sent.push((to, batch));
    }
    fn sync(&mut self) {
        self.sync = true;
    }
    // The replica's host hands it these as they happen.
    fn reset(&mut self, _: GroupId) {}
    fn apply(&mut self, a: Applied<'_>) {
        if a.db == 0 {
            self.record = a.data.to_vec();
        }
    }
    fn proposed(&mut self, _: GroupId, _: u64, _: Term, _: Index) {}
    fn dropped(&mut self, _: GroupId, _: u64, _: Dropped) {}
    fn config(&mut self, _: ConfigRequest) {}
    fn fault(&mut self, _: GroupId, index: Index, err: SealError) {
        panic!("entry {index} failed to open: {err:?}");
    }
    fn change_refused(&mut self, _: GroupId, why: ProposeError) {
        panic!("{why:?}");
    }
    fn parked(&mut self, _: GroupId, index: Index, db: u64) {
        self.parked.push((index, db));
    }
}

pub type N = Node<SimDisk, TestCiphers>;

/// Three voters, each a node, its host and its replica; links can be cut one way.
pub struct Three {
    pub group: GroupId,
    pub nodes: Vec<N>,
    pub hosts: Vec<Hx>,
    pub reps: Vec<Replica>,
    pub cut: BTreeSet<(NodeId, NodeId)>,
    pub now: SimTime,
    /// The time between two ticks, and how far ahead of it these nodes' clocks are.
    pub pace: std::time::Duration,
    pub ahead: std::time::Duration,
    /// The same for each node by itself: how far ahead, and how wrong it may be.
    pub clocks: Option<[(std::time::Duration, std::time::Duration); 3]>,
    /// How wrong every clock may be, if that is known.
    pub error: Option<std::time::Duration>,
    /// When set, the first read of key 0 by each node the moment it first serves.
    pub probe: Option<Vec<(usize, Option<Vec<u8>>)>>,
}

impl Three {
    pub fn new() -> Self {
        Self::with_window(Settings::default().window_bytes)
    }

    /// Three voters whose windows close at `window_bytes` of records.
    pub fn with_window(window_bytes: usize) -> Self {
        Self::with(window_bytes, &Membership::new([1, 2, 3]))
    }

    /// Three nodes that are `members`.
    pub fn with(window_bytes: usize, members: &Membership) -> Self {
        Self::of(G, window_bytes, members)
    }

    /// The same of another group.
    pub fn of(group: GroupId, window_bytes: usize, members: &Membership) -> Self {
        let log = SealLog::default();
        let nodes = (1..=3)
            .map(|id| {
                let s = Settings {
                    raft: Config::new(id, group),
                    window_bytes,
                    ..Settings::default()
                };
                // Database 0 is where the storage path's records are sealed.
                let c = TestCiphers::new(id, [0, DB], log.clone());
                let mut n = Node::open(id, SimDisk::new(), c, s, Entropy::new(id)).unwrap();
                let v = Some(pscale_blob::Version::new("1"));
                n.create_group(group, members.clone(), 0, v);
                n
            })
            .collect();
        Self {
            group,
            nodes,
            hosts: (0..3).map(|_| Hx::default()).collect(),
            reps: (0..3)
                .map(|_| {
                    let mut s = pscale_txn::Settings::default();
                    if pscale_txn::is_spread(DB) {
                        s.snapshot_keep = std::time::Duration::from_secs(1);
                        s.several_groups = true;
                    }
                    Replica::new(s, group)
                })
                .collect(),
            cut: BTreeSet::new(),
            now: SimTime::ZERO,
            pace: std::time::Duration::from_millis(10),
            ahead: std::time::Duration::ZERO,
            clocks: None,
            error: None,
            probe: None,
        }
    }

    /// Syncs node `i`'s writes; its replica observes the node.
    pub fn feed(&mut self, i: usize) {
        let (n, h, r) = (&mut self.nodes[i], &mut self.hosts[i], &mut self.reps[i]);
        while std::mem::take(&mut h.sync) {
            n.synced(&mut r.host(h)).unwrap();
        }
        assert!(r.take_fault().is_none(), "every record replays");
        let of_group = (self.ahead, self.error);
        let own = self.clocks.map(|c| (c[i].0, Some(c[i].1)));
        let (ahead, error) = own.unwrap_or(of_group);
        let now = self.now + ahead;
        match error {
            Some(e) => r.advance_within(Bounds::around(now, e)),
            None => r.advance(now),
        }
        r.observe(n);
        if let Some(p) = self.probe.as_mut()
            && !p.iter().any(|(j, _)| *j == i)
            && let Some(e) = r.engine()
        {
            let id = e.begin(BeginOptions::new(Isolation::Serializable));
            let v = e.read(id, &key(0)).unwrap().done().expect("no wait");
            let v = v.has().expect("no files");
            p.push((i, v.map(<[u8]>::to_vec)));
            e.rollback(id).unwrap();
        }
    }

    /// Delivers messages until quiet, dropping those on cut links.
    pub fn exchange(&mut self) {
        for _ in 0..100 {
            let mut any = false;
            for i in 0..3 {
                self.feed(i);
            }
            for i in 0..3 {
                for (to, batch) in std::mem::take(&mut self.hosts[i].sent) {
                    if self.cut.contains(&(i as NodeId + 1, to)) {
                        continue;
                    }
                    any = true;
                    let j = (to - 1) as usize;
                    self.nodes[j].receive(&mut self.reps[j].host(&mut self.hosts[j]), batch);
                }
            }
            if !any {
                return;
            }
        }
    }

    pub fn tick(&mut self, who: &[usize]) {
        self.now = self.now + self.pace;
        for &i in who {
            self.nodes[i].tick(&mut self.reps[i].host(&mut self.hosts[i]));
        }
        self.exchange();
    }

    pub fn leader(&self, among: &[usize]) -> Option<usize> {
        among
            .iter()
            .copied()
            .find(|&i| self.nodes[i].raft(self.group).unwrap().role() == Role::Leader)
    }

    /// Ticks `who` until one of them leads and serves.
    pub fn serving(&mut self, who: &[usize]) -> usize {
        for _ in 0..3_000 {
            if let Some(l) = self.leader(who)
                && self.reps[l].engine().is_some()
            {
                return l;
            }
            self.tick(who);
        }
        panic!("no leader served");
    }

    /// Commits a write of `v` to key 0 on `l`'s engine and closes the window.
    pub fn write(&mut self, l: usize, v: u8) -> pscale_txn::TxnId {
        let id = self.commit(l, &key(0), v).expect("submitted");
        let (n, h) = (&mut self.nodes[l], &mut self.hosts[l]);
        n.close_windows(&mut self.reps[l].host(h));
        id
    }

    /// Commits a write of `v` to `k` on `l`'s engine, leaving the window open.
    pub fn commit(&mut self, l: usize, k: &[u8], v: u8) -> Result<pscale_txn::TxnId, TxnError> {
        let e = self.reps[l].engine().expect("serving");
        let id = e.begin(BeginOptions::new(Isolation::Serializable));
        assert_eq!(e.write(id, k, Some(&[v]), false), Ok(Step::Done(())));
        let (n, h) = (&mut self.nodes[l], &mut self.hosts[l]);
        let c = self.reps[l].commit(id, n, h)?;
        assert!(matches!(c, Commit::Pending(_)));
        Ok(id)
    }
}

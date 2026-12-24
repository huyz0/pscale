//! A real txlog group of three hand-driven nodes as the engine's [`CommitLog`]: each commit
//! record is sealed, replicated by Raft, written to each node's log store and applied, and
//! the followers replay it into engines of their own. The isolation tests run their commits
//! through it, so Postgres's outcomes are checked with the real log underneath.

#[path = "../../../txlog/tests/common/keys.rs"]
#[allow(dead_code)]
mod keys;

use keys::{SealLog, TestCiphers};
use pscale_clock::Timestamp;
use pscale_raft::{Config, Index, Membership, NodeId, ProposeError, Role, Term};
use pscale_sim::{Entropy, SimDisk};
use pscale_txlog::{
    Applied, Batch, ConfigRequest, Dropped, GroupId, Host, Node, SealError, Settings,
};
use pscale_txn::{CommitLog, CommitRecord, Engine};

const G: GroupId = 7;
/// The database of every record: the isolation tests' keys carry no prefix.
const DB: u64 = 10;

#[derive(Default)]
struct Hx {
    sent: Vec<(NodeId, Batch)>,
    sync: bool,
    /// (index, record) of each applied record.
    applied: Vec<(Index, Vec<u8>)>,
    proposed: Option<Index>,
}

impl Host for Hx {
    fn send(&mut self, to: NodeId, batch: Batch) {
        self.sent.push((to, batch));
    }
    fn sync(&mut self) {
        self.sync = true;
    }
    fn reset(&mut self, _: GroupId) {}
    fn apply(&mut self, a: Applied<'_>) {
        self.applied.push((a.index, a.data.to_vec()));
    }
    fn proposed(&mut self, _: GroupId, _: u64, _: Term, index: Index) {
        self.proposed = Some(index);
    }
    fn dropped(&mut self, _: GroupId, window: u64, why: Dropped) {
        panic!("window {window} dropped: {why:?}");
    }
    fn config(&mut self, _: ConfigRequest) {}
    fn fault(&mut self, _: GroupId, index: Index, err: SealError) {
        panic!("entry {index} failed to open: {err:?}");
    }
    fn change_refused(&mut self, _: GroupId, why: ProposeError) {
        panic!("{why:?}");
    }
    fn parked(&mut self, _: GroupId, _: Index, db: u64) {
        panic!("parked {db}");
    }
}

/// Three voters; the leader's records come from the engine under test, the followers'
/// engines replay what they apply.
pub struct TxlogLog {
    nodes: Vec<Node<SimDisk, TestCiphers>>,
    hosts: Vec<Hx>,
    followers: Vec<Engine>,
    leader: usize,
    scratch: Vec<u8>,
    /// Every record appended, in order.
    pub records: Vec<CommitRecord>,
}

impl TxlogLog {
    pub fn new() -> Self {
        let log = SealLog::default();
        let nodes = (1..=3)
            .map(|id| {
                let s = Settings {
                    raft: Config::new(id, G),
                    ..Settings::default()
                };
                let c = TestCiphers::new(id, [DB], log.clone());
                let mut n = Node::open(id, SimDisk::new(), c, s, Entropy::new(id)).unwrap();
                n.create_group(
                    G,
                    Membership::new([1, 2, 3]),
                    0,
                    Some(pscale_blob::Version::new("1")),
                );
                n
            })
            .collect();
        let mut l = Self {
            nodes,
            hosts: (0..3).map(|_| Hx::default()).collect(),
            followers: (0..3)
                .map(|_| Engine::new(pscale_txn::Settings::default(), Timestamp::ZERO))
                .collect(),
            leader: 0,
            scratch: Vec::new(),
            records: Vec::new(),
        };
        // Elect, then wait out the new leader's lease before it takes writes.
        let mut led = 0;
        for _ in 0..5_000 {
            for i in 0..3 {
                l.nodes[i].tick(&mut l.hosts[i]);
            }
            l.exchange();
            if let Some(i) = (0..3).find(|&i| l.nodes[i].raft(G).unwrap().role() == Role::Leader) {
                l.leader = i;
                led += 1;
                if led > 200 {
                    return l;
                }
            }
        }
        panic!("no leader");
    }

    fn settle(&mut self, i: usize) {
        let (n, h) = (&mut self.nodes[i], &mut self.hosts[i]);
        while std::mem::take(&mut h.sync) {
            n.synced(h).unwrap();
        }
        for (_, data) in std::mem::take(&mut h.applied) {
            if i != self.leader {
                self.followers[i]
                    .replay_encoded(&data)
                    .expect("a follower replays the record");
            }
        }
    }

    fn exchange(&mut self) {
        for _ in 0..100 {
            for i in 0..3 {
                self.settle(i);
            }
            let mut any = false;
            for i in 0..3 {
                for (to, batch) in std::mem::take(&mut self.hosts[i].sent) {
                    any = true;
                    let j = (to - 1) as usize;
                    self.nodes[j].receive(&mut self.hosts[j], batch);
                }
            }
            if !any {
                return;
            }
        }
        panic!("no quiet");
    }

    /// Every follower's memtable holds exactly the leader engine's versions.
    pub fn check_followers(&self, leader: &Engine) {
        let want = versions(leader);
        for (i, f) in self.followers.iter().enumerate() {
            if i != self.leader {
                assert_eq!(versions(f), want, "follower {} diverged", i + 1);
            }
        }
    }
}

impl CommitLog for TxlogLog {
    /// Appends through the leader and returns once every node applied the entry: the
    /// caller then reports it durable.
    fn append(&mut self, record: &CommitRecord) {
        self.records.push(record.clone());
        self.scratch.clear();
        record.encode_into(&mut self.scratch);
        let l = self.leader;
        self.nodes[l]
            .submit(&mut self.hosts[l], G, DB, &self.scratch)
            .expect("the leader takes the record");
        self.nodes[l].close_windows(&mut self.hosts[l]);
        let index = self.hosts[l].proposed.take().expect("proposed");
        self.exchange();
        // The followers hear at the next tick what is committed.
        self.nodes[l].tick(&mut self.hosts[l]);
        self.exchange();
        for n in &self.nodes {
            assert!(n.applied(G).unwrap() >= index, "applied everywhere");
        }
    }
}

fn versions(e: &Engine) -> Vec<(Vec<u8>, Timestamp, Option<Vec<u8>>)> {
    let m = e.memory();
    let keys: Vec<Vec<u8>> = m
        .scan_versions(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            Timestamp::ZERO,
        )
        .map(|x| x.key.to_vec())
        .collect();
    let mut out = Vec::new();
    for k in keys {
        let mut ts = Timestamp::ZERO;
        while let Some(next) = m.first_after(&k, ts) {
            let v = m
                .get(&k, next)
                .expect("a version")
                .value
                .map(<[u8]>::to_vec);
            out.push((k.clone(), next, v));
            ts = next;
        }
    }
    out
}

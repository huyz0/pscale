//! Nodes driven by hand, without the simulator: a runtime that records every call, one-voter
//! and two-voter groups, and message exchange until quiet.

use super::keys::{SealLog, TestCiphers};
use pscale_raft::{Config, Index, Membership, NodeId, ProposeError, Role, Term};
use pscale_sim::{Entropy, SimDisk};
use pscale_txlog::{
    Applied, Batch, ConfigRequest, Dropped, GroupId, Host, Node, SealError, Settings,
};

pub const G: GroupId = 7;

/// Everything a node asked of its runtime.
#[derive(Default)]
pub struct Rec {
    pub sent: Vec<(NodeId, Batch)>,
    pub sync: bool,
    pub applied: Vec<(Index, u32, u64, Vec<u8>)>,
    pub proposed: Vec<(u64, Term, Index)>,
    pub dropped: Vec<(u64, Dropped)>,
    pub config: Vec<ConfigRequest>,
    pub faults: Vec<(Index, SealError)>,
    pub refused: Vec<ProposeError>,
    pub parked: Vec<(Index, u64)>,
    /// The entries of one large record told as committed, and what it answers.
    pub committed: Vec<(Term, Index)>,
    pub knows: bool,
}

impl Host for Rec {
    fn send(&mut self, to: NodeId, batch: Batch) {
        self.sent.push((to, batch));
    }
    fn sync(&mut self) {
        self.sync = true;
    }
    fn reset(&mut self, _: GroupId) {}
    fn committed(&mut self, _: GroupId, term: Term, index: Index) -> bool {
        self.committed.push((term, index));
        self.knows
    }
    fn apply(&mut self, a: Applied<'_>) {
        self.applied
            .push((a.index, a.ordinal, a.db, a.data.to_vec()));
    }
    fn proposed(&mut self, _: GroupId, window: u64, term: Term, index: Index) {
        self.proposed.push((window, term, index));
    }
    fn dropped(&mut self, _: GroupId, window: u64, why: Dropped) {
        self.dropped.push((window, why));
    }
    fn config(&mut self, req: ConfigRequest) {
        self.config.push(req);
    }
    fn fault(&mut self, _: GroupId, index: Index, err: SealError) {
        self.faults.push((index, err));
    }
    fn change_refused(&mut self, _: GroupId, why: ProposeError) {
        self.refused.push(why);
    }
    fn parked(&mut self, _: GroupId, index: Index, db: u64) {
        self.parked.push((index, db));
    }
}

pub type N = Node<SimDisk, TestCiphers>;

pub fn node(id: NodeId, voters: &[NodeId]) -> N {
    keeping(id, voters, Settings::default().retained_bytes)
}

/// A node that keeps this much of the log for a member that lacks it.
pub fn keeping(id: NodeId, voters: &[NodeId], retained_bytes: usize) -> N {
    let s = Settings {
        raft: Config::new(id, G),
        retained_bytes,
        ..Settings::default()
    };
    let c = TestCiphers::new(id, [10, 20], SealLog::default());
    let mut n = Node::open(id, SimDisk::new(), c, s, Entropy::new(id)).unwrap();
    n.create_group(
        G,
        Membership::new(voters.iter().copied()),
        0,
        Some(pscale_blob::Version::new("1")),
    );
    // A second create is ignored.
    n.create_group(G, Membership::new([99]), 0, None);
    n
}

pub fn settle(n: &mut N, h: &mut Rec) {
    while std::mem::take(&mut h.sync) {
        n.synced(h).unwrap();
    }
}

/// A one-voter group, led.
pub fn leader() -> (N, Rec) {
    let mut n = node(1, &[1]);
    let mut h = Rec::default();
    while n.raft(G).unwrap().role() != Role::Leader {
        n.tick(&mut h);
        settle(&mut n, &mut h);
    }
    // The lease of a new leader runs out before it takes writes.
    for _ in 0..200 {
        n.tick(&mut h);
        settle(&mut n, &mut h);
    }
    (n, h)
}

pub fn pair() -> (N, Rec, N, Rec) {
    let (mut a, mut ha) = (node(1, &[1, 2]), Rec::default());
    let (mut b, mut hb) = (node(2, &[1, 2]), Rec::default());
    for _ in 0..2_000 {
        a.tick(&mut ha);
        b.tick(&mut hb);
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        if [&a, &b]
            .iter()
            .any(|n| n.raft(G).unwrap().role() == Role::Leader)
        {
            break;
        }
    }
    if b.raft(G).unwrap().role() == Role::Leader {
        return (b, hb, a, ha);
    }
    assert_eq!(a.raft(G).unwrap().role(), Role::Leader);
    for _ in 0..200 {
        a.tick(&mut ha);
        b.tick(&mut hb);
        exchange(&mut a, &mut ha, &mut b, &mut hb);
    }
    (a, ha, b, hb)
}

pub fn exchange(a: &mut N, ha: &mut Rec, b: &mut N, hb: &mut Rec) {
    for _ in 0..50 {
        settle(a, ha);
        settle(b, hb);
        let (sa, sb) = (std::mem::take(&mut ha.sent), std::mem::take(&mut hb.sent));
        if sa.is_empty() && sb.is_empty() {
            return;
        }
        for (to, batch) in sa {
            assert_eq!(to, b.id());
            b.receive(hb, batch);
        }
        for (to, batch) in sb {
            assert_eq!(to, a.id());
            a.receive(ha, batch);
        }
    }
}

pub fn multi(id: NodeId, groups: &[GroupId]) -> N {
    let mut s = Settings {
        raft: Config::new(id, 0),
        ..Settings::default()
    };
    if id == 2 {
        // Never campaigns, and grants votes from the start (no restart lease).
        s.raft.election_ticks = 1_000_000;
        s.raft.check_quorum = false;
    }
    let c = TestCiphers::new(id, [10, 20], SealLog::default());
    let mut n = Node::open(id, SimDisk::new(), c, s, Entropy::new(id)).unwrap();
    for &g in groups {
        n.create_group(
            g,
            Membership::new([1, 2]),
            0,
            Some(pscale_blob::Version::new("1")),
        );
    }
    n
}

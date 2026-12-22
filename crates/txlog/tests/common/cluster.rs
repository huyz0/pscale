//! A txlog cluster in `pscale-sim`: six nodes two per AZ on the Tokyo profile, each a
//! [`Node`] over a [`SimDisk`], a shared config store, clients submitting numbered records to
//! the leader, and an oracle checked on every apply.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use pscale_raft::{ConfigRecord, Index, Membership, NodeId as RaftId, Term};
use pscale_sim::{Actor, Config as WorldConfig, Ctx, Entropy, NodeId, Profile, SimDisk, World};
use pscale_txlog::{
    Applied, Batch, ConfigRequest, Dropped, GroupId, Host, Node, Settings, SubmitError, wire,
};

pub use super::app::App;
use super::keys::{SealLog, TestCiphers};
pub use super::oracle::{Answer, ConfigStore, Oracle};

/// The one group of these runs.
pub const GROUP: GroupId = 1;
/// The databases records are written for.
pub const DBS: [u64; 3] = [100, 200, 300];

const TICK: u64 = 1;
const WINDOW: u64 = 2;
const CLIENT: u64 = 3;
const CONFIG: u64 = 1 << 32;

/// The tick: OQ-35's 10 ms.
pub const TICK_EVERY: Duration = Duration::from_millis(10);
const WINDOW_EVERY: Duration = Duration::from_micros(500);
const CONFIG_LATENCY: Duration = Duration::from_millis(30);

/// The host calls of one handler, carried out when it returns.
#[derive(Default)]
pub struct Out {
    sends: Vec<(RaftId, Batch)>,
    sync: bool,
    config: Vec<ConfigRequest>,
    applied: Vec<(Term, Index, u32, u64, u64)>,
    /// Each applied record's bytes, for an [`App`].
    data: Vec<Vec<u8>>,
    proposed: Vec<(u64, Term, Index)>,
    dropped: Vec<(u64, Dropped)>,
    faults: u64,
}

impl Host for Out {
    fn send(&mut self, to: RaftId, batch: Batch) {
        // As it goes over a wire.
        let (from, mut bytes) = (batch[0].msg.from, Vec::new());
        wire::encode(&batch, &mut bytes);
        assert_eq!(wire::decode(from, to, bytes.into()).as_ref(), Ok(&batch));
        self.sends.push((to, batch));
    }
    fn sync(&mut self) {
        self.sync = true;
    }
    fn apply(&mut self, a: Applied<'_>) {
        let id = u64::from_be_bytes(a.data[..8].try_into().expect("an id"));
        self.applied.push((a.term, a.index, a.ordinal, a.db, id));
        self.data.push(a.data.to_vec());
    }
    fn proposed(&mut self, _group: GroupId, window: u64, term: Term, index: Index) {
        self.proposed.push((window, term, index));
    }
    fn dropped(&mut self, _group: GroupId, window: u64, why: Dropped) {
        self.dropped.push((window, why));
    }
    fn config(&mut self, req: ConfigRequest) {
        self.config.push(req);
    }
    fn fault(&mut self, _group: GroupId, _index: Index, _err: pscale_txlog::SealError) {
        self.faults += 1;
    }
    // The plan's membership steps are asked again on the next leader.
    fn change_refused(&mut self, _group: GroupId, _why: pscale_raft::ProposeError) {}
    // No key is revoked in a simulated run.
    fn parked(&mut self, _group: GroupId, index: Index, db: u64) {
        panic!("parked {db} at {index}");
    }
}

/// Shared between the nodes of a run.
#[derive(Clone)]
pub struct Shared {
    pub config: Rc<RefCell<ConfigStore>>,
    pub oracle: Rc<RefCell<Oracle>>,
    pub seals: SealLog,
}

/// One simulated node: the txlog node, its client and its pending config requests.
pub struct TxNode {
    pub id: RaftId,
    pub node: Option<Node<SimDisk, TestCiphers>>,
    pub settings: Settings,
    pub shared: Shared,
    /// Windows open on this node: their record ids by window number.
    windows: BTreeMap<u64, Vec<u64>>,
    /// Entries this node proposed: their record ids by (term, index).
    proposed: BTreeMap<(Term, Index), Vec<u64>>,
    window_armed: bool,
    next_record: u64,
    config_queue: BTreeMap<u64, ConfigRequest>,
    next_config: u64,
    syncs: u64,
    /// Records this node's client submits, at most; 0 for none.
    pub budget: u64,
    /// How often the client submits; `burst` records at a time.
    pub every: Duration,
    pub burst: u64,
    /// Recovery messages received, for a failure message.
    pub seen: Vec<String>,
    /// A membership change to these voters, started at the next tick.
    pub change: Option<BTreeSet<RaftId>>,
    /// The application, if any, in place of the numbered-record client.
    pub app: Option<Box<dyn App>>,
}

impl TxNode {
    fn new(id: RaftId, settings: Settings, shared: Shared, budget: u64, every: Duration) -> Self {
        let mut n = Self {
            id,
            node: None,
            settings,
            shared,
            windows: BTreeMap::new(),
            proposed: BTreeMap::new(),
            window_armed: false,
            next_record: 0,
            config_queue: BTreeMap::new(),
            next_config: 0,
            syncs: 0,
            budget,
            every,
            burst: 1,
            seen: Vec::new(),
            change: None,
            app: None,
        };
        n.boot(SimDisk::new(), &mut Entropy::new(id));
        n
    }

    fn ciphers(&self) -> TestCiphers {
        TestCiphers::new(self.id * 7919, DBS, self.shared.seals.clone())
    }

    /// Opens the node on `disk`; a new disk gets the group from the config record.
    fn boot(&mut self, disk: SimDisk, rng: &mut Entropy) {
        let mut node = Node::open(
            self.id,
            disk,
            self.ciphers(),
            self.settings.clone(),
            rng.fork(),
        )
        .expect("the log store opens");
        if node.raft(GROUP).is_none() {
            let c = self.shared.config.borrow();
            node.create_group(
                GROUP,
                c.record.membership(),
                c.record.epoch,
                Some(super::oracle::ver(c.version)),
            );
        }
        self.node = Some(node);
        self.windows.clear();
        self.proposed.clear();
        self.window_armed = false;
        self.config_queue.clear();
    }

    /// The restart after a crash: the disk loses what was not synced, then the node replays.
    pub fn reboot(&mut self, rng: &mut Entropy) {
        let mut disk = self.node.take().expect("a node").into_disk();
        disk.crash(rng);
        // The new life applies its log again from the start.
        self.shared.oracle.borrow_mut().applied.remove(&self.id);
        if let Some(app) = self.app.as_mut() {
            app.reboot();
        }
        self.boot(disk, rng);
    }

    fn run(
        &mut self,
        ctx: &mut Ctx<'_, Batch>,
        f: impl FnOnce(&mut Node<SimDisk, TestCiphers>, &mut Out),
    ) {
        let mut out = Out::default();
        f(self.node.as_mut().expect("running"), &mut out);
        if let Some(r) = self.node.as_ref().and_then(|n| n.raft(GROUP)) {
            let st = format!(
                "role {:?} term {} leader {:?} epoch {} promised {}",
                r.role(),
                r.term(),
                r.leader(),
                r.epoch(),
                r.promised()
            );
            if self.seen.last().is_none_or(|l| !l.ends_with(&st)) {
                self.seen
                    .push(format!("{} {st}", pscale_sim::Clock::now(ctx)));
            }
        }
        self.settle(ctx, out);
    }

    fn settle(&mut self, ctx: &mut Ctx<'_, Batch>, out: Out) {
        for (to, batch) in out.sends {
            ctx.send((to - 1) as NodeId, batch);
        }
        if out.sync {
            self.syncs += 1;
            ctx.fsync(self.syncs);
        }
        for req in out.config {
            self.next_config += 1;
            self.config_queue.insert(self.next_config, req);
            ctx.set_timer(CONFIG_LATENCY, CONFIG + self.next_config);
        }
        for &(window, term, index) in &out.proposed {
            if let Some(ids) = self.windows.remove(&window) {
                self.proposed.insert((term, index), ids);
            }
        }
        for (window, _) in &out.dropped {
            self.windows.remove(window);
        }
        assert_eq!(out.faults, 0, "a committed entry failed to open");
        let mut oracle = self.shared.oracle.borrow_mut();
        for &(term, index, ordinal, _db, id) in &out.applied {
            oracle.record(self.id, index, term, id, ordinal);
            if let Some(ids) = self.proposed.get(&(term, index))
                && ids.get(ordinal as usize) == Some(&id)
            {
                oracle.ack(id);
            }
        }
        drop(oracle);
        if let Some(app) = self.app.as_mut() {
            for &(window, term, index) in &out.proposed {
                app.proposed(window, term, index);
            }
            for &(window, why) in &out.dropped {
                app.dropped(window, why);
            }
            for (&(term, index, ordinal, db, _), data) in out.applied.iter().zip(&out.data) {
                app.apply(&Applied {
                    group: GROUP,
                    term,
                    index,
                    ordinal,
                    db,
                    data,
                });
            }
            if let Some(node) = self.node.as_ref() {
                app.observe(node);
            }
            let mut oracle = self.shared.oracle.borrow_mut();
            for id in app.take_acked() {
                oracle.ack(id);
            }
        }
    }

    fn client(&mut self, ctx: &mut Ctx<'_, Batch>) {
        if let Some(mut app) = self.app.take() {
            let mut out = Out::default();
            let now = pscale_sim::Clock::now(ctx);
            app.client(self.node.as_mut().expect("running"), &mut out, now);
            self.app = Some(app);
            if !self.window_armed {
                self.window_armed = true;
                ctx.set_timer(WINDOW_EVERY, WINDOW);
            }
            self.settle(ctx, out);
            return;
        }
        // A burst interleaves databases in one window: 100, 200, 300, 100, ...
        for _ in 0..self.burst.max(1) {
            if self.next_record >= self.budget {
                break;
            }
            let id = self.id << 40 | self.next_record;
            let db = DBS[(self.next_record % DBS.len() as u64) as usize];
            let mut rec = id.to_be_bytes().to_vec();
            rec.extend_from_slice(&[0x42; 56]);
            let mut out = Out::default();
            let r = self
                .node
                .as_mut()
                .expect("running")
                .submit(&mut out, GROUP, db, &rec);
            match r {
                Ok((window, ordinal)) => {
                    let ids = self.windows.entry(window).or_default();
                    assert_eq!(ids.len(), ordinal as usize);
                    ids.push(id);
                    self.next_record += 1;
                    self.shared.oracle.borrow_mut().submitted += 1;
                    if !self.window_armed {
                        self.window_armed = true;
                        ctx.set_timer(WINDOW_EVERY, WINDOW);
                    }
                }
                Err(SubmitError::NotLeader(_)) => {}
                Err(e) => panic!("submit: {e:?}"),
            }
            self.settle(ctx, out);
        }
    }
}

impl Actor for TxNode {
    type Msg = Batch;

    fn on_start(&mut self, ctx: &mut Ctx<'_, Batch>) {
        ctx.set_timer(TICK_EVERY, TICK);
        ctx.set_timer(self.every, CLIENT);
        // A restarted node may have state to flush (a resume record) at once.
        self.run(ctx, |n, out| n.tick(out));
    }

    fn on_message(&mut self, ctx: &mut Ctx<'_, Batch>, _from: NodeId, msg: Batch) {
        for e in &msg {
            use pscale_raft::Body::*;
            let recovery = matches!(
                e.msg.body,
                Promise { .. } | AdoptFrom { .. } | Adopt { .. } | Install { .. }
            ) || e.msg.body.is_for_recoverer();
            if recovery {
                let b = format!("{:?}", e.msg.body);
                self.seen.push(format!(
                    "{} from {}: {}",
                    pscale_sim::Clock::now(ctx),
                    e.msg.from,
                    &b[..b.len().min(90)]
                ));
            }
        }
        self.run(ctx, |n, out| n.receive(out, msg));
    }

    fn on_timer(&mut self, ctx: &mut Ctx<'_, Batch>, timer: u64) {
        match timer {
            TICK => {
                ctx.set_timer(TICK_EVERY, TICK);
                if let Some(voters) = self.change.take() {
                    self.run(ctx, |n, out| {
                        let _ = n.change_membership(out, GROUP, voters, BTreeSet::new());
                    });
                }
                self.run(ctx, |n, out| n.tick(out));
            }
            WINDOW => {
                self.window_armed = false;
                self.run(ctx, |n, out| n.close_windows(out));
            }
            CLIENT => {
                ctx.set_timer(self.every, CLIENT);
                self.client(ctx);
            }
            t if t > CONFIG => {
                let Some(req) = self.config_queue.remove(&(t - CONFIG)) else {
                    return;
                };
                let answer = self.shared.config.borrow_mut().answer(&req);
                self.run(ctx, |n, out| match (req, answer) {
                    (ConfigRequest::Read { group }, Answer::Read(rec, v)) => {
                        n.config_read(out, group, rec, v)
                    }
                    (ConfigRequest::Cas { group, origin, .. }, Answer::Cas(v)) => {
                        n.cas_done(out, group, origin, v)
                    }
                    _ => unreachable!("answers match requests"),
                });
            }
            _ => {}
        }
    }

    fn on_durable(&mut self, ctx: &mut Ctx<'_, Batch>, token: u64) {
        if token != self.syncs {
            return;
        }
        self.run(ctx, |n, out| n.synced(out).expect("the sync succeeds"));
    }
}

/// The AZ of each of the six nodes.
pub const AZ: [usize; 6] = [0, 0, 1, 1, 2, 2];

/// A world of six voters of [`GROUP`], each client submitting up to `budget` records, one
/// every `every` while its node leads.
pub fn world(
    profile: Profile,
    config: WorldConfig,
    settings: Settings,
    budget: u64,
    every: Duration,
) -> (World<TxNode>, Shared) {
    let shared = Shared {
        config: Rc::new(RefCell::new(ConfigStore {
            record: ConfigRecord {
                voters: (1..=6).collect(),
                ..ConfigRecord::default()
            },
            version: 1,
            ..ConfigStore::default()
        })),
        oracle: Rc::default(),
        seals: SealLog::default(),
    };
    let nodes = (1..=6)
        .map(|id| TxNode::new(id, settings.clone(), shared.clone(), budget, every))
        .collect();
    (World::new(profile, AZ.to_vec(), nodes, config), shared)
}

/// The ids of the current voters, from the config record.
pub fn voters(shared: &Shared) -> Membership {
    shared.config.borrow().record.membership()
}

/// Every record acknowledged is applied by every live voter, and nothing was applied twice
/// at an index (checked as it happened).
pub fn check_end(w: &World<TxNode>, shared: &Shared) {
    let oracle = shared.oracle.borrow();
    let where_ = &oracle.at;
    let voters = voters(shared);
    for id in &oracle.acked {
        let index = where_[id];
        for v in &voters.voters {
            if w.is_down((*v - 1) as NodeId) {
                continue;
            }
            let applied = oracle.applied.get(v).map_or(&[][..], |a| &a[..]);
            assert!(
                applied.binary_search(&index).is_ok(),
                "AckSurvives: record {id:#x} at index {index} not applied by voter {v}\n{}",
                dump(w, shared)
            );
        }
    }
}

/// Every node's view, for a failure message.
pub fn dump(w: &World<TxNode>, shared: &Shared) -> String {
    let mut s = format!("config {:?}\n", shared.config.borrow().record);
    for n in 0..6 {
        let t = w.node(n);
        let r = t.node.as_ref().and_then(|x| x.raft(GROUP));
        let applied = shared
            .oracle
            .borrow()
            .applied
            .get(&t.id)
            .map_or(0, |a| a.len());
        match r {
            Some(r) => {
                s += &format!(
                    "node {} down={} role={:?} term={} epoch={} promised={} leader={:?} commit={} last={} applied={} members={:?} recovering={:?}\n",
                    t.id,
                    w.is_down(n),
                    r.role(),
                    r.term(),
                    r.epoch(),
                    r.promised(),
                    r.leader(),
                    r.commit(),
                    r.last_index(),
                    applied,
                    r.membership().voters,
                    t.node
                        .as_ref()
                        .and_then(|x| x.recoverer(GROUP))
                        .map(|x| x.phase()),
                )
            }
            None => s += &format!("node {} no group\n", t.id),
        }
        for l in &t.seen {
            s += &format!("    {l}\n");
        }
    }
    s
}

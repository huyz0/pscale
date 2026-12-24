//! One process of the simulated group: a log node, its replica, its buckets' files, and the
//! futures it runs. What it calls is what the runtime calls; every wait is a poll.

use std::future::poll_fn;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;

use super::prepared::{self, Rest};
use super::*;
use pscale_clock::Bounds;
use pscale_txn::{Branch, Message};

/// How a logged record ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Committed,
    Failed,
    Unknown,
}

/// The records every node applied, by index and ordinal: they must be the same everywhere.
pub type Truth = Arc<Mutex<BTreeMap<(Index, u32), (u64, Vec<u8>)>>>;

#[derive(Default)]
pub struct Wire {
    pub sent: Vec<(NodeId, Batch)>,
    pub sync: bool,
    /// Logs that began anew, over all processes.
    resets: Arc<AtomicU64>,
    truth: Truth,
    rest: Option<Rest>,
}

impl Host for Wire {
    fn send(&mut self, to: NodeId, batch: Batch) {
        self.sent.push((to, batch));
    }
    fn sync(&mut self) {
        self.sync = true;
    }
    fn reset(&mut self, _: GroupId) {
        self.resets.fetch_add(1, Ordering::Relaxed);
    }
    fn apply(&mut self, a: Applied<'_>) {
        if let Some(rest) = &self.rest {
            prepared::applied(rest, &a);
        }
        let mut t = self.truth.lock().unwrap();
        let this = (a.db, a.data.to_vec());
        let first = t
            .entry((a.index, a.ordinal))
            .or_insert_with(|| this.clone());
        assert_eq!(*first, this, "two records at {} {}", a.index, a.ordinal);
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
        panic!("entry {index} of database {db} parked");
    }
}

/// Every database's key is derived from its id; nonces come from a seed.
pub struct Seeded(pub Entropy);

impl Ciphers for Seeded {
    type Aead = SeededAead;
    fn dek(&self, db: u64) -> Option<Key> {
        Some(Key::from_bytes([db as u8 + 1; 32]))
    }
    fn revoked(&self, _: u64) -> bool {
        false
    }
    fn aead(&mut self, key: &Key) -> SeededAead {
        SeededAead::new(key, SeededRandom::new(self.0.fork()))
    }
}

pub struct State {
    /// None once the process crashed: what still runs of it is a request on its way.
    pub node: Option<Node<SimDisk, Seeded>>,
    pub wire: Wire,
    pub rep: Replica,
    outcomes: BTreeMap<TxnId, Outcome>,
    /// The other groups, if transactions reach them, and the outcomes on their way to the log.
    pub rest: Option<Rest>,
    pub telling: BTreeMap<Branch, TxnId>,
    /// How wrong its clock may be, where groups commit together, and what it has to tell them.
    pub error: Option<Duration>,
    pub talk: Vec<Message>,
    /// Stopped by the operating system: it answers nobody.
    pub asleep: bool,
    random: Entropy,
    now: SimTime,
}

impl State {
    /// Makes `call` on the node; the replica follows it.
    pub fn on(&mut self, call: Call) {
        let Some(node) = self.node.as_mut() else {
            return;
        };
        let mut host = self.rep.host(&mut self.wire);
        match call {
            Call::Tick => node.tick(&mut host),
            Call::Receive(b) => node.receive(&mut host, b),
            Call::Synced => node.synced(&mut host).unwrap(),
            Call::CloseWindows => node.close_windows(&mut host),
        }
        self.follow();
    }

    /// What the runtime does after every call.
    fn follow(&mut self) {
        let Some(node) = self.node.as_mut() else {
            return;
        };
        assert_eq!(self.rep.take_fault(), None);
        match self.error {
            Some(e) => self.rep.advance_within(Bounds::around(self.now, e)),
            None => self.rep.advance(self.now),
        }
        self.rep.observe(node);
        // Unless the world plays the other groups.
        if self.error.is_some() && self.rest.is_none() {
            self.rep.pursue(node, &mut self.wire);
            self.talk.append(&mut self.rep.take_messages());
        }
        self.rep.purge(node, &mut self.wire);
        drop(self.rep.take_gone());
        let acked: Vec<TxnId> = self.rep.take_acked().collect();
        let mut ended: Vec<_> = acked
            .into_iter()
            .map(|id| (id, Outcome::Committed))
            .collect();
        let prepared = self.rep.take_prepared().into_iter();
        ended.extend(prepared.map(|(id, _)| (id, Outcome::Committed)));
        let failed = self.rep.take_failed().into_iter();
        ended.extend(failed.map(|(id, _)| (id, Outcome::Failed)));
        let unknown = self.rep.take_unknown().into_iter();
        ended.extend(unknown.map(|id| (id, Outcome::Unknown)));
        for (id, how) in ended {
            let before = self.outcomes.insert(id, how);
            assert_eq!(before, None, "{id:?} is told twice, now {how:?}");
        }
    }

    pub fn advance(&mut self, now: SimTime) {
        self.now = now;
        match self.error {
            Some(e) => self.rep.advance_within(Bounds::around(now, e)),
            None => self.rep.advance(now),
        }
    }

    pub fn engine(&mut self) -> Option<&mut Engine> {
        self.node.as_ref().filter(|_| !self.asleep)?;
        self.rep.engine()
    }

    /// What became of the record `id`, if it is known.
    pub fn outcome(&mut self, id: TxnId) -> Option<Outcome> {
        self.outcomes.remove(&id)
    }

    /// Prepares `id` in the log: its branch, or none if that failed.
    pub fn prepare(&mut self, id: TxnId, here: bool) -> Option<Branch> {
        let node = self.node.as_mut()?;
        let b = self.rep.branch(id)?;
        let parts = prepared::parts(b, here);
        let r = self.rep.prepare(id, parts, node, &mut self.wire);
        self.follow();
        (r == Ok(true)).then_some(b)
    }

    pub fn log_outcome(&mut self, o: pscale_txn::Outcome) -> Option<TxnId> {
        let node = self.node.as_mut()?;
        let id = self.rep.log_outcome(o, node, &mut self.wire);
        self.follow();
        id
    }

    /// Commits `id` with its parts in `others`; whether it is under way.
    pub fn commit_with(&mut self, id: TxnId, db: u64, others: Vec<Branch>) -> bool {
        let Some(node) = self.node.as_mut().filter(|_| !self.asleep) else {
            return false;
        };
        let w = &mut self.wire;
        let others = others.into_iter().map(|o| (o, 0)).collect();
        let r = self.rep.commit_with(id, db, others, node, w);
        self.follow();
        r.is_ok()
    }

    /// A message of another group.
    pub fn hear(&mut self, m: Message) {
        if let Some(node) = self.node.as_mut() {
            self.rep.receive_message(m, node, &mut self.wire);
            self.follow();
        }
    }

    /// Commits `id` through the log.
    pub fn commit(&mut self, id: TxnId) -> Result<Commit, TxnError> {
        let node = self.node.as_mut().filter(|_| !self.asleep);
        let node = node.ok_or(TxnError::NoSuchTxn)?;
        let c = self.rep.commit(id, node, &mut self.wire);
        self.follow();
        c
    }
}

pub enum Call {
    Tick,
    Receive(Batch),
    Synced,
    CloseWindows,
}

/// One process.
#[derive(Clone)]
pub struct Process {
    pub state: Arc<Mutex<State>>,
    pub files: Arc<BTreeMap<u64, Files<NoZones>>>,
    pub time: Arc<VirtualTime>,
}

impl Process {
    /// Starts node `id` on `disk`: it applies its log from where that begins.
    pub fn start(
        id: NodeId,
        disk: SimDisk,
        cell: &Cell,
        truth: &Truth,
        rest: Option<&Rest>,
        seed: u64,
    ) -> Self {
        let mut rng = Entropy::new(seed);
        let s = txlog::Settings {
            raft: raft_config(id, cell.group),
            retained_bytes: cell.retained,
            ..txlog::Settings::default()
        };
        let mut node = Node::open(id, disk, Seeded(rng.fork()), s, rng.fork()).unwrap();
        if node.raft(cell.group).is_none() {
            let v = Some(pscale_blob::Version::new("1"));
            node.create_group(cell.group, Membership::new([1, 2, 3]), 0, v);
        }
        let layout = layout();
        let shared = cell.shared(id, rng.fork());
        let files = |b| (b, Files::new(b, shared.clone()));
        Self {
            files: Arc::new(layout.buckets().map(files).collect()),
            state: Arc::new(Mutex::new(State {
                node: Some(node),
                wire: Wire {
                    truth: truth.clone(),
                    resets: cell.resets.clone(),
                    rest: rest.cloned(),
                    ..Wire::default()
                },
                rep: Replica::with_files(cell.txn, cell.group, &layout),
                outcomes: BTreeMap::new(),
                rest: rest.cloned(),
                telling: BTreeMap::new(),
                error: None,
                talk: Vec::new(),
                asleep: false,
                random: rng.fork(),
                now: SimTime::ZERO,
            })),
            time: cell.time.clone(),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the outcome of `id`; unknown if the process dies first.
    pub async fn outcome(&self, id: TxnId) -> Outcome {
        poll_fn(|_| {
            let mut s = self.state();
            match s.outcomes.remove(&id) {
                Some(o) => Poll::Ready(o),
                None if s.node.is_none() => Poll::Ready(Outcome::Unknown),
                None => Poll::Pending,
            }
        })
        .await
    }

    /// The bucket's files as this leadership found them, for a read that needs them.
    pub async fn load(&self, bucket: u64) -> Result<(), FoldError> {
        let (tenure, known) = {
            let s = self.state();
            let t = s.rep.tenure().cloned().ok_or(FoldError::Over)?;
            (t, s.rep.known(bucket))
        };
        let files = self.files[&bucket].load(&tenure, &known).await?;
        self.state().rep.show_first(&tenure, bucket, files);
        Ok(())
    }

    /// One round of the leader's background work on `bucket`, if it has some or is `forced` to.
    /// None if not; else when to come back though the engine has none.
    pub async fn maintain(
        self,
        bucket: u64,
        forced: bool,
    ) -> Result<Option<Option<Timestamp>>, FoldError> {
        let tenure = {
            let s = self.state();
            if s.node.is_none() || !(forced || s.rep.wants_folder(bucket)) {
                return Ok(None);
            }
            s.rep.tenure().cloned()
        };
        let Some(tenure) = tenure else {
            return Ok(None);
        };
        let host = BucketHost { p: &self, bucket };
        let round = self.files[&bucket].maintain(&tenure, &host).await?;
        Ok(Some(round.next))
    }
}

struct BucketHost<'a> {
    p: &'a Process,
    bucket: u64,
}

impl BucketHost<'_> {
    async fn logged(&self, tenure: &Tenure, id: Option<TxnId>) -> Result<(), FoldError> {
        let Some(id) = id else {
            let over = tenure.is_over() || self.p.state().rep.tenure().is_none();
            return Err(if over {
                FoldError::Over
            } else {
                FoldError::Log
            });
        };
        match self.p.outcome(id).await {
            Outcome::Committed => Ok(()),
            Outcome::Failed => Err(FoldError::Log),
            Outcome::Unknown => Err(FoldError::Over),
        }
    }
}

impl pscale_fold::Host for BucketHost<'_> {
    fn due(&self) -> bool {
        self.p.state().rep.fold_due(self.bucket)
    }

    fn work(&self) -> Work {
        self.p.state().rep.fold_work(self.bucket).unwrap()
    }

    fn random(&self) -> u128 {
        let r = &mut self.p.state().random;
        u128::from(r.next_u64()) << 64 | u128::from(r.next_u64())
    }

    async fn log(&self, tenure: &Tenure, record: Record) -> Result<(), FoldError> {
        let id = {
            let s = &mut *self.p.state();
            let id =
                (s.node.as_mut()).and_then(|n| s.rep.log_record(tenure, &record, n, &mut s.wire));
            s.follow();
            id
        };
        self.logged(tenure, id).await
    }

    async fn installed(
        &self,
        tenure: &Tenure,
        freeze_index: u64,
        folds: Vec<Fold>,
        settled: u64,
    ) -> Result<(), FoldError> {
        let id = {
            let s = &mut *self.p.state();
            let id = s.node.as_mut().and_then(|n| {
                let w = &mut s.wire;
                (s.rep).log_installed(tenure, self.bucket, freeze_index, folds, settled, n, w)
            });
            s.follow();
            id
        };
        self.logged(tenure, id).await
    }

    fn show(&self, tenure: &Tenure, files: Option<Arc<View>>) {
        let mut s = self.p.state();
        s.rep.show(tenure, self.bucket, files);
        drop(s.rep.take_gone());
    }
}

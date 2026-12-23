//! Three processes, a network, disks and an object store, stepped one millisecond at a time from
//! one seed: messages late, lost, twice or cut off; processes killed or stopped for a while;
//! requests refused, slow, or done with the answer lost.

mod faults;

use std::task::{Context, Poll, Waker};

use super::node::*;
use super::prepared::{self, Rest};
use super::session::*;
use super::*;

const STEP: Duration = Duration::from_millis(1);
/// Steps between two ticks of the log.
const TICK: u64 = 10;

type Work = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;
type Round =
    std::pin::Pin<Box<dyn Future<Output = Result<Option<Option<Timestamp>>, FoldError>> + Send>>;

/// Polls `f` once.
fn poll<T>(f: &mut std::pin::Pin<Box<dyn Future<Output = T> + Send>>) -> Option<T> {
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => Some(v),
        Poll::Pending => None,
    }
}

/// One bucket's work, begun as [`pscale_fold::maintain()`] says it is to be: when the engine has
/// some, when the round before asked for another, and after one that failed.
#[derive(Default)]
struct Folding {
    round: Option<Round>,
    not_before: u64,
    again: Option<Timestamp>,
    failed: bool,
}

/// One machine, with the process on it.
struct Machine {
    p: Process,
    /// Its disk while no process runs.
    disk: Option<SimDisk>,
    /// Down, or stopped by the operating system, until this step.
    until: u64,
    missed_ticks: u64,
    /// When each sync asked for is done.
    syncs: Vec<u64>,
    clients: Vec<Work>,
    /// The background work on each bucket.
    folders: BTreeMap<u64, Folding>,
    /// How far its clock is ahead, and how wrong it may be where groups commit together.
    skew: Duration,
    error: Option<Duration>,
}

/// What a run went through.
#[derive(Clone, Copy, Debug, Default)]
pub struct Counts {
    pub crashes: u64,
    pub pauses: u64,
    pub cuts: u64,
    pub rounds_failed: u64,
    /// Terms some node led in.
    pub leaders: u64,
    /// Records of the storage path in the log.
    pub folds: u64,
    pub compactions: u64,
    /// Install records that let the log go.
    pub purges: u64,
    /// Outcomes of transactions over several groups.
    pub outcomes: u64,
    pub locks_only: u64,
    /// Install records and prepares they name as not in the files.
    pub needed: u64,
    /// Snapshots of other groups taken here, and refused.
    pub taken: u64,
    pub too_old: u64,
    /// Logs that began anew after what a node lacked was let go.
    pub resets: u64,
}

impl std::ops::AddAssign for Counts {
    fn add_assign(&mut self, o: Self) {
        self.crashes += o.crashes;
        self.pauses += o.pauses;
        self.cuts += o.cuts;
        self.rounds_failed += o.rounds_failed;
        self.leaders += o.leaders;
        self.folds += o.folds;
        self.compactions += o.compactions;
        self.purges += o.purges;
        self.outcomes += o.outcomes;
        self.locks_only += o.locks_only;
        self.needed += o.needed;
        self.taken += o.taken;
        self.too_old += o.too_old;
        self.resets += o.resets;
    }
}

pub struct World {
    pub cell: Cell,
    pub truth: Truth,
    /// The other groups, if transactions reach them.
    pub rest: Option<Rest>,
    pub history: History,
    counts: Counts,
    pub serializable: bool,
    machines: Vec<Machine>,
    /// Messages, by arrival.
    wire: BTreeMap<(u64, u64), (usize, usize, Batch)>,
    cut: BTreeSet<(usize, usize)>,
    /// What dead processes left running, each until a step: their requests are on their way.
    ghosts: Vec<(u64, Work)>,
    step: u64,
    seq: u64,
    rng: Entropy,
    chaos: bool,
    /// Its machines run other groups too: whoever steps them all breaks them and brings clients.
    pub shared: bool,
}

impl World {
    pub fn new(seed: u64) -> Self {
        SPREAD.set(false);
        Self::with(seed, None, Duration::ZERO)
    }

    /// The log is kept for nobody who lacks more than about ten entries.
    pub fn anew(seed: u64) -> Self {
        Self::new(seed).forgetting(seed)
    }

    /// The same with transactions that prepare.
    pub fn spread_anew(seed: u64) -> Self {
        Self::spread(seed).forgetting(seed)
    }

    fn forgetting(mut self, seed: u64) -> Self {
        self.cell.retained = 1_000 * (seed % 3) as usize;
        for i in 0..3 {
            self.crash(i, 0);
        }
        self
    }

    /// Some transactions prepare for a commit with other groups.
    pub fn spread(seed: u64) -> Self {
        SPREAD.set(true);
        // Half of them keep little for snapshots they have not seen.
        let keep = Duration::from_millis(500 * (1 - seed % 2));
        let mut w = Self::with(seed, Some(Rest::default()), keep);
        w.serializable = false;
        // Their clocks are within 5 ms of one that is 5 ms ahead of the simulation's.
        for m in &mut w.machines {
            m.skew /= 4;
            m.error = Some(Duration::from_millis(5));
            m.disk = Some(SimDisk::new());
        }
        w
    }

    fn with(seed: u64, rest: Option<Rest>, keep: Duration) -> Self {
        let mut rng = Entropy::new(seed);
        let mut cell = Cell::new(rng.next_u64());
        cell.txn.snapshot_keep = keep;
        cell.txn.several_groups = SPREAD.get();
        let truth = Truth::default();
        let machines = (1..=3)
            .map(|id| Machine {
                p: Process::start(
                    id,
                    SimDisk::new(),
                    &cell,
                    &truth,
                    rest.as_ref(),
                    rng.next_u64(),
                ),
                disk: None,
                until: 0,
                missed_ticks: 0,
                syncs: Vec::new(),
                clients: Vec::new(),
                folders: layout()
                    .buckets()
                    .map(|b| (b, Folding::default()))
                    .collect(),
                skew: Duration::from_millis(rng.below(40)),
                error: None,
            })
            .collect();
        Self {
            cell,
            truth,
            rest,
            history: History::default(),
            counts: Counts::default(),
            serializable: seed.is_multiple_of(2),
            machines,
            wire: BTreeMap::new(),
            cut: BTreeSet::new(),
            ghosts: Vec::new(),
            step: 0,
            seq: 0,
            rng,
            chaos: true,
            shared: false,
        }
    }

    /// One of several groups on the same machines, whose clocks are ahead and wrong by `clocks`.
    pub fn sharing(
        seed: u64,
        group: GroupId,
        txn: Settings,
        clocks: [(Duration, Duration); 3],
    ) -> Self {
        SPREAD.set(true);
        let mut w = Self::with(seed, None, Duration::ZERO);
        (w.cell.group, w.cell.txn, w.shared) = (group, txn, true);
        w.serializable = false;
        for (i, (skew, error)) in clocks.into_iter().enumerate() {
            let m = &mut w.machines[i];
            (m.skew, m.error) = (skew, Some(error));
            m.disk = Some(SimDisk::new());
        }
        w
    }

    /// Without faults or clients.
    pub fn quiet(seed: u64) -> Self {
        Self::keeping(seed, Duration::ZERO)
    }

    /// The same, with `txn.snapshot_keep`.
    pub fn keeping(seed: u64, keep: Duration) -> Self {
        SPREAD.set(false);
        let mut w = Self::with(seed, None, keep);
        w.chaos = false;
        w.cell.calm();
        w
    }

    /// How far every clock is ahead of the simulation's.
    pub fn set_skew(&mut self, skew: Duration) {
        self.machines.iter_mut().for_each(|m| m.skew = skew);
    }

    /// What the run went through so far.
    pub fn counts(&self) -> Counts {
        let mut c = self.counts;
        c.resets = self.cell.resets.load(Ordering::Relaxed);
        let mut purged = 0;
        for (db, data) in self.truth.lock().unwrap().values() {
            let p = pscale_txn::Prepare::decode(data);
            c.locks_only += u64::from(p.is_some_and(|p| p.writes.is_empty()));
            if *db != 0 {
                continue;
            }
            let Some(record) = Record::decode(data) else {
                c.outcomes += 1;
                continue;
            };
            match record {
                Record::Freeze { .. } => c.folds += 1,
                Record::Compact { .. } => c.compactions += 1,
                Record::Installed(i) => {
                    c.purges += u64::from(i.purge > purged);
                    purged = purged.max(i.purge);
                }
            }
        }
        if let Some(rest) = &self.rest {
            let rest = rest.lock().unwrap();
            (c.taken, c.too_old) = (rest.taken, rest.too_old);
            c.needed = super::prepared::check_needs(self);
        }
        let terms = |m: &Machine| Some(m.p.state().node.as_ref()?.raft(self.cell.group)?.term());
        c.leaders = self.machines.iter().filter_map(terms).max().unwrap_or(0);
        c
    }

    fn now(&self, i: usize) -> SimTime {
        let t = self.cell.time.now().as_nanos();
        SimTime::from_nanos(t + self.machines[i].skew.as_nanos() as u64)
    }

    /// Makes `call` on machine `i` and sends what it says.
    fn call(&mut self, i: usize, call: Call) {
        let now = self.now(i);
        {
            let mut s = self.machines[i].p.state();
            s.advance(now);
            s.on(call);
        }
        self.flush(i);
    }

    fn flush(&mut self, i: usize) {
        let (sent, sync) = {
            let mut s = self.machines[i].p.state();
            let w = &mut s.wire;
            (std::mem::take(&mut w.sent), std::mem::take(&mut w.sync))
        };
        if sync {
            let done = self.step + 1 + self.rng.below(3);
            self.machines[i].syncs.push(done);
        }
        for (to, batch) in sent {
            let to = to as usize - 1;
            if self.cut.contains(&(i, to)) || self.chaos && self.rng.chance(0.01) {
                continue;
            }
            let late = match self.chaos && self.rng.chance(0.05) {
                true => self.rng.below(100),
                false => self.rng.below(3),
            };
            self.seq += 1;
            let at = (self.step + 1 + late, self.seq);
            self.wire.insert(at, (i, to, batch));
        }
    }

    /// One step of everything.
    pub fn step(&mut self) {
        self.step += 1;
        self.cell.time.advance(STEP);
        while let Some(e) = self.wire.first_entry()
            && e.key().0 <= self.step
        {
            let (_, to, batch) = e.remove();
            if self.machines[to].until <= self.step {
                self.call(to, Call::Receive(batch));
            }
        }
        for i in 0..3 {
            self.run(i);
        }
        let step = self.step;
        (self.ghosts).retain_mut(|(until, f)| *until > step && poll(f).is_none());
        if self.chaos && !self.shared {
            self.disturb();
        }
    }

    fn run(&mut self, i: usize) {
        let tick = self.step.is_multiple_of(TICK);
        let m = &mut self.machines[i];
        if m.until > self.step {
            m.missed_ticks += u64::from(tick);
            return;
        }
        if let Some(disk) = m.disk.take() {
            m.missed_ticks = 0;
            let id = i as NodeId + 1;
            let seed = self.rng.next_u64();
            m.p = Process::start(id, disk, &self.cell, &self.truth, self.rest.as_ref(), seed);
            let mut s = m.p.state();
            s.error = m.error;
        }
        m.p.state().asleep = false;
        // A process that was stopped first learns how long.
        for _ in 0..std::mem::take(&mut m.missed_ticks) + u64::from(tick) {
            self.call(i, Call::Tick);
        }
        let step = self.step;
        let m = &mut self.machines[i];
        let before = m.syncs.len();
        m.syncs.retain(|&at| at > step);
        if m.syncs.len() < before {
            self.call(i, Call::Synced);
        }
        self.serve(i);
        if let Some(rest) = &self.rest {
            prepared::step(&mut self.machines[i].p.state(), rest, &mut self.rng);
        }
        let m = &mut self.machines[i];
        m.clients.retain_mut(|c| poll(c).is_none());
        self.fold(i);
        if self.step.is_multiple_of(2) {
            self.call(i, Call::CloseWindows);
        }
        self.flush(i);
    }

    /// Clients come to whichever node serves.
    fn serve(&mut self, i: usize) {
        let m = &mut self.machines[i];
        let now = SimTime::from_nanos(self.cell.time.now().as_nanos() + m.skew.as_nanos() as u64);
        m.p.state().advance(now);
        if !self.chaos
            || self.shared
            || m.clients.len() >= CLIENTS
            || m.p.state().engine().is_none()
        {
            return;
        }
        self.seq += 1;
        let c = Client::new(m.p.clone(), self.rng.fork(), self.seq);
        let c = c.run(self.serializable, self.history.clone());
        m.clients.push(Box::pin(c));
    }

    fn fold(&mut self, i: usize) {
        let m = &mut self.machines[i];
        for (&bucket, f) in &mut m.folders {
            if f.round.is_none() && f.not_before <= self.step {
                let now = m.p.state().rep.now();
                let forced = f.failed || f.again.is_some_and(|at| at <= now);
                f.round = Some(Box::pin(m.p.clone().maintain(bucket, forced)));
            }
            let Some(done) = f.round.as_mut().and_then(poll) else {
                continue;
            };
            (f.round, f.not_before) = (None, self.step + 1);
            f.failed = done.is_err();
            match done {
                // Nothing was to do yet.
                Ok(None) => {}
                Ok(Some(again)) => f.again = again,
                Err(e) => {
                    assert!(expected(&e), "a round failed: {e:?}");
                    self.counts.rounds_failed += 1;
                    f.not_before += 20;
                }
            }
        }
    }

    /// The faults end; what was begun does too.
    pub fn calm(&mut self) {
        self.no_faults();
        for _ in 0..QUIET {
            self.step();
        }
        assert!(self.machines.iter().all(|m| m.clients.is_empty()));
    }

    /// The node that serves, waiting for one.
    pub fn leader(&mut self) -> usize {
        for _ in 0..20_000 {
            for i in 0..3 {
                let m = &self.machines[i];
                if m.until <= self.step && m.p.state().engine().is_some() {
                    return i;
                }
            }
            self.step();
        }
        panic!("no node serves");
    }

    pub fn process(&self, i: usize) -> Process {
        self.machines[i].p.clone()
    }

    /// Steps until `f` is done.
    pub fn block_on<T>(&mut self, f: impl Future<Output = T> + Send + 'static) -> T {
        let mut f: std::pin::Pin<Box<dyn Future<Output = T> + Send>> = Box::pin(f);
        for _ in 0..20_000 {
            if let Some(v) = poll(&mut f) {
                return v;
            }
            self.step();
        }
        panic!("it hangs");
    }
}

/// Whether a fault of the store or the end of a leadership explains `e`.
pub fn expected(e: &FoldError) -> bool {
    use FoldError::{Contended, Log, Over, Stale};
    let why = format!("{e:?}");
    matches!(e, Contended | Log | Over | Stale)
        || ["Exhausted", "Ambiguous", "Fenced"]
            .iter()
            .any(|w| why.contains(w))
}

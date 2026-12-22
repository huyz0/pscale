//! A session whose transaction goes from group to group.

use pscale_clock::Bounds;

use super::super::session::{Client, Gone, Txn};
use super::*;

/// The processes of each group that run, by machine, and which machines do not hear each other.
pub type Directory = Arc<Mutex<(Vec<[Option<Process>; 3]>, BTreeSet<(usize, usize)>)>>;

/// Who learned what when, in milliseconds of the simulation.
#[derive(Debug, Default)]
pub struct Events {
    /// Transactions acknowledged, by their place in the history.
    pub told: Vec<(u64, usize)>,
    pub read: Vec<(u64, u8, Option<u64>)>,
    pub snapshots: Vec<(u64, Timestamp)>,
    /// Machines whose leader has a commit under way, to be killed at a step.
    pub strikes: Vec<(u64, usize)>,
}

/// Key `k` of group `g` among all groups' keys.
pub fn global(g: usize, k: u8) -> u8 {
    g as u8 * KEYS + k
}

struct Part {
    client: Client,
    branch: Branch,
    txn: Txn,
    machine: usize,
}

pub struct Trip {
    home: usize,
    name: TxnName,
    names: Arc<Mutex<BTreeSet<TxnName>>>,
    directory: Directory,
    events: Arc<Mutex<Events>>,
    history: session::History,
    time: Arc<VirtualTime>,
    clock: (Duration, Duration),
    rng: Entropy,
    parts: BTreeMap<usize, Part>,
    /// The groups it wrote or locked in, the first first: that one decides.
    order: Vec<usize>,
}

impl Trip {
    pub fn new(g: &mut Groups, home: usize, name: TxnName) -> Self {
        g.names[home].lock().unwrap().insert(name);
        Self {
            home,
            name,
            names: g.names[home].clone(),
            directory: g.directory.clone(),
            events: g.events.clone(),
            history: g.history.clone(),
            time: g.worlds[0].cell.time.clone(),
            clock: g.clocks[home],
            rng: g.rng.fork(),
            parts: BTreeMap::new(),
            order: vec![],
        }
    }

    fn now(&self) -> u64 {
        self.time.now().as_nanos() / 1_000_000
    }

    /// A snapshot that begins now.
    fn snapshot(&self) -> Timestamp {
        let (skew, error) = self.clock;
        let ts = Bounds::around(self.time.now() + skew, error).snapshot();
        let mut e = self.events.lock().unwrap();
        e.snapshots.push((self.now(), ts));
        ts
    }

    /// The node that serves group `g`, if this one reaches it.
    fn leader(&self, g: usize) -> Option<(usize, Process)> {
        let d = self.directory.lock().unwrap();
        let hears = |i| !d.1.contains(&(self.home, i)) && !d.1.contains(&(i, self.home));
        let mut up = (0..3)
            .filter(|i| hears(*i))
            .filter_map(|i| Some((i, d.0[g][i].clone()?)));
        up.find(|(_, p)| p.state().engine().is_some())
    }

    /// Opens the transaction in group `g`, unless it is.
    fn open(&mut self, g: usize, o: BeginOptions, first: Timestamp) -> Result<(), Gone> {
        if self.parts.contains_key(&g) {
            return Ok(());
        }
        let (machine, p) = self.leader(g).ok_or(Gone)?;
        let begun = p.state().rep.begin_part(self.name, o);
        let (id, branch) = begun.ok_or(Gone)?;
        let mut client = Client::new(p, self.rng.fork(), self.name.number);
        client.id = id;
        let txn = Txn::new(first, o.isolation == Isolation::ReadCommitted);
        self.parts.insert(
            g,
            Part {
                client,
                branch,
                txn,
                machine,
            },
        );
        Ok(())
    }

    async fn statements(&mut self, o: BeginOptions) -> Result<(), Gone> {
        let first = self.snapshot();
        let mut ts = first;
        let mut idle = self.rng.chance(0.03);
        for n in 0..1 + self.rng.below(6) {
            let g = self.rng.below(GROUPS as u64) as usize;
            let think = match std::mem::take(&mut idle) {
                // Idle for longer than a part lives by itself.
                true => 2_500,
                false => self.rng.below(8),
            };
            self.time.sleep(Duration::from_millis(think)).await;
            let read_committed = o.isolation == Isolation::ReadCommitted;
            if read_committed {
                ts = self.snapshot();
            }
            self.open(g, o, first)?;
            let k = self.rng.below(u64::from(KEYS)) as u8;
            let part = self.parts.get_mut(&g).expect("open");
            let c = &mut part.client;
            if read_committed {
                c.p.state().engine().ok_or(Gone)?.statement(c.id)?;
            }
            for db in [db_of(0), db_of(3)] {
                c.ask(|e, id| Ok(Step::Done(e.snapshot_at(id, db, ts)?)))
                    .await?;
            }
            let view = c.p.state().engine().ok_or(Gone)?.view(c.id)?;
            assert_eq!(view.ts(), ts);
            let read = part.txn.reads.len();
            // Statements of all groups have different numbers.
            let new = self.name.number << 8 | n;
            let done = c.act(&mut part.txn, view, k, new, o.read_only).await;
            let at = self.time.now().as_nanos() / 1_000_000;
            let reads = part.txn.reads[read..].iter();
            let mut e = self.events.lock().unwrap();
            e.read
                .extend(reads.map(|(_, k, v)| (at, global(g, *k), *v)));
            drop(e);
            done?;
            if (c.locked || !part.txn.writes.is_empty()) && !self.order.contains(&g) {
                self.order.push(g);
            }
        }
        Ok(())
    }

    /// Ends the parts in `groups`; some never hear of it.
    fn drop_parts(&mut self, groups: &[usize]) {
        for g in groups {
            let c = &self.parts[g].client;
            if self.rng.chance(0.8)
                && let Some(e) = c.p.state().engine()
            {
                let _ = e.rollback(c.id);
            }
        }
    }

    pub async fn run(mut self) {
        let mut o = BeginOptions::new(match self.rng.chance(0.4) {
            true => Isolation::ReadCommitted,
            false => Isolation::RepeatableRead,
        });
        o.read_only = self.rng.chance(0.2);
        let went = self.statements(o).await.is_ok();
        let all: Vec<usize> = self.parts.keys().copied().collect();
        if !went {
            self.drop_parts(&all);
            self.note(None, None);
        } else {
            let only_read: Vec<_> = (all.iter().copied())
                .filter(|g| !self.order.contains(g))
                .collect();
            self.drop_parts(&only_read);
            self.commit().await;
        }
    }

    /// Puts what it did in the history, and gives its place there.
    fn note(&self, branch: Option<Branch>, end: Option<Outcome>) -> usize {
        let read_committed = self.parts.values().next();
        let mut all = Txn::new(
            read_committed.map_or(Timestamp::ZERO, |p| p.txn.snapshot),
            read_committed.is_some_and(|p| p.txn.read_committed),
        );
        for (g, p) in &self.parts {
            let t = &p.txn;
            let reads = t.reads.iter();
            all.reads
                .extend(reads.map(|(ts, k, v)| (*ts, global(*g, *k), *v)));
            all.inserts.extend(t.inserts.iter().map(|k| global(*g, *k)));
            let writes = t.writes.iter();
            all.writes.extend(writes.map(|(k, v)| (global(*g, *k), *v)));
        }
        (all.branch, all.end) = (branch, end);
        let mut h = self.history.lock().unwrap();
        h.push(all);
        h.len() - 1
    }

    async fn commit(&mut self) {
        let Some((first, others)) = self.order.split_first() else {
            self.note(None, Some(Outcome::Committed));
            return;
        };
        let part = &self.parts[first];
        let (p, id) = (part.client.p.clone(), part.client.id);
        let others: Vec<Branch> = others.iter().map(|g| self.parts[g].branch).collect();
        let i = if others.is_empty() {
            let c = p.state().commit(id);
            let ts = match c {
                Ok(Commit::Pending(ts)) => ts,
                Ok(Commit::Done(_)) => {
                    self.note(None, Some(Outcome::Committed));
                    return;
                }
                _ => {
                    self.note(None, None);
                    return;
                }
            };
            let i = self.note(None, Some(Outcome::Unknown));
            self.history.lock().unwrap()[i].at = Some(ts);
            i
        } else {
            let i = self.note(Some(part.branch), Some(Outcome::Unknown));
            // Another part may be gone without this session knowing.
            if self.rng.chance(0.05)
                && let Some(e) = (self.parts[&self.order[1]].client.p.state()).engine()
            {
                let _ = e.rollback(others[0].id);
            }
            if !p.state().commit_with(id, db_of(0), others) {
                self.history.lock().unwrap()[i].end = None;
                return;
            }
            i
        };
        if self.rng.chance(0.03) {
            let at = self.now() + 5 + self.rng.below(40);
            let mut e = self.events.lock().unwrap();
            e.strikes.push((at, self.parts[first].machine));
        }
        let end = p.outcome(id).await;
        self.history.lock().unwrap()[i].end = Some(end);
        if end == Outcome::Committed {
            let now = self.now();
            self.events.lock().unwrap().told.push((now, i));
        }
    }
}

/// Its node forgets its name with it.
impl Drop for Trip {
    fn drop(&mut self) {
        self.names.lock().unwrap().remove(&self.name);
    }
}

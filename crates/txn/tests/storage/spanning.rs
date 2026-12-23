//! AC-8 and AC-9: three groups over files on the same three machines, whose clocks are wrong, with
//! transactions that span them, while machines die, stop and lose touch and what the groups tell
//! each other is late, lost or told twice.

mod trip;

use std::collections::VecDeque;
use std::task::{Context, Poll, Waker};

use pscale_txn::{Branch, Message, TxnName};

use super::node::{Outcome, Process};
use super::*;
use trip::{Directory, Events, Trip};

const GROUPS: usize = 3;
/// Sessions open at once on a machine.
const SESSIONS: usize = 5;
const TIMEOUT: Duration = Duration::from_secs(1);
/// `participant_timeout` and 5 s, after which nothing may be left of any fault.
const AFTER: u64 = 6_000;

type Work = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

/// What a run went through.
#[derive(Clone, Copy, Debug, Default)]
struct Went {
    crashes: u64,
    spanned: u64,
    refused: u64,
    unknown: u64,
    lost: u64,
    folds: u64,
}

struct Groups {
    worlds: Vec<World>,
    directory: Directory,
    sessions: Vec<Vec<Work>>,
    /// Transactions whose session runs, by machine.
    names: Vec<Arc<Mutex<BTreeSet<TxnName>>>>,
    starts: [u64; 3],
    events: Arc<Mutex<Events>>,
    history: session::History,
    wire: BTreeMap<(u64, u64), (usize, Message)>,
    /// Machines that do not hear each other, and those whose logs do not.
    cut: BTreeSet<(usize, usize)>,
    log_cut: BTreeSet<(usize, usize)>,
    clocks: [(Duration, Duration); 3],
    step: u64,
    seq: u64,
    rng: Entropy,
    chaos: bool,
    went: Went,
}

impl Groups {
    fn new(seed: u64) -> Self {
        let mut rng = Entropy::new(seed);
        // True time is 8 ms ahead of the simulation's; each machine knows its own error.
        let clocks = [(); 3].map(|()| {
            let error = rng.below(8_001);
            let skew = 8_000 - error + rng.below(2 * error + 1);
            (Duration::from_micros(skew), Duration::from_micros(error))
        });
        let txn = Settings {
            fold_bytes: 700,
            fold_age: Duration::from_secs(2),
            participant_timeout: TIMEOUT,
            snapshot_keep: Duration::from_millis(500),
            several_groups: true,
            ..Settings::default()
        };
        let world = |g| World::sharing(rng.next_u64(), G + g, txn, clocks);
        Self {
            worlds: (0..GROUPS as u64).map(world).collect(),
            directory: Directory::default(),
            sessions: (0..3).map(|_| vec![]).collect(),
            names: (0..3).map(|_| Arc::default()).collect(),
            starts: [0; 3],
            events: Arc::default(),
            history: session::History::default(),
            wire: BTreeMap::new(),
            cut: BTreeSet::new(),
            log_cut: BTreeSet::new(),
            clocks,
            step: 0,
            seq: 0,
            rng,
            chaos: true,
            went: Went::default(),
        }
    }

    /// One millisecond of everything.
    fn step(&mut self) {
        self.step += 1;
        self.deliver();
        self.worlds.iter_mut().for_each(World::step);
        self.collect();
        let up = |w: &World, i| w.is_up(i).then(|| w.process(i));
        let all = (self.worlds.iter()).map(|w| [0, 1, 2].map(|i| up(w, i)));
        self.directory.lock().unwrap().0 = all.collect();
        self.directory.lock().unwrap().1.clone_from(&self.cut);
        for h in 0..3 {
            if self.worlds[0].is_up(h) {
                self.home(h);
            }
        }
        if self.chaos {
            self.disturb();
        }
    }

    fn deliver(&mut self) {
        while let Some(e) = self.wire.first_entry()
            && e.key().0 <= self.step
        {
            let (to, m) = e.remove();
            let w = &self.worlds[(m.to.group - G) as usize];
            if w.is_up(to) || w.wakes(to) {
                w.process(to).state().hear(m);
            } else if w.process(to).state().asleep {
                // Its socket keeps it: read before the process knows how long it slept.
                self.seq += 1;
                self.wire.insert((self.step + 1, self.seq), (to, m));
            }
        }
    }

    /// Takes what the groups' leaders say, and sends it to all who might lead.
    fn collect(&mut self) {
        for i in 0..3 {
            for g in 0..GROUPS {
                let talk = std::mem::take(&mut self.worlds[g].process(i).state().talk);
                for m in talk {
                    (0..3).for_each(|to| self.send(i, to, m));
                }
            }
        }
    }

    fn send(&mut self, from: usize, to: usize, m: Message) {
        let (chaos, rng) = (self.chaos, &mut self.rng);
        if self.cut.contains(&(from, to)) || chaos && rng.chance(0.05) {
            self.went.lost += 1;
            return;
        }
        for _ in 0..1 + u64::from(chaos && rng.chance(0.05)) {
            let late = match chaos && rng.chance(0.1) {
                true => rng.below(1_500),
                false => rng.below(3),
            };
            self.seq += 1;
            self.wire.insert((self.step + 1 + late, self.seq), (to, m));
        }
    }

    /// The sessions on machine `h`, and the names it keeps alive elsewhere.
    fn home(&mut self, h: usize) {
        self.sessions[h].retain_mut(|s| {
            let done = s.as_mut().poll(&mut Context::from_waker(Waker::noop()));
            done == Poll::Pending
        });
        if self.step.is_multiple_of(200) {
            let names = self.names[h].lock().unwrap().clone();
            for w in &self.worlds {
                for to in (0..3).filter(|to| w.is_up(*to) && !self.cut.contains(&(h, *to))) {
                    w.process(to).state().rep.keep(names.iter().copied());
                }
            }
        }
        if self.chaos && self.sessions[h].len() < SESSIONS && self.rng.chance(0.2) {
            self.seq += 1;
            let name = TxnName {
                node: h as u64,
                start: self.starts[h],
                number: self.seq,
            };
            let trip = Trip::new(self, h, name);
            self.sessions[h].push(Box::pin(trip.run()));
        }
    }

    fn crash(&mut self, i: usize, down: u64) {
        self.worlds.iter_mut().for_each(|w| w.crash(i, down));
        self.sessions[i].clear();
        self.names[i].lock().unwrap().clear();
        self.starts[i] += 1;
        self.went.crashes += 1;
    }

    fn disturb(&mut self) {
        let i = self.rng.below(3) as usize;
        let all_up = (0..3).all(|i| self.worlds[0].is_up(i));
        let step = self.step;
        let due: Vec<_> = {
            let strikes = &mut self.events.lock().unwrap().strikes;
            strikes.extract_if(.., |(at, _)| *at <= step).collect()
        };
        let struck = due.first().map(|(_, i)| *i);
        if let Some(i) = struck.filter(|_| all_up) {
            self.crash(i, 500);
        } else if all_up && self.rng.chance(0.001) {
            let down = 20 + self.rng.below(600);
            self.crash(i, down);
        } else if all_up && self.rng.chance(0.0007) {
            let steps = 100 + self.rng.below(900);
            self.worlds.iter_mut().for_each(|w| w.pause(i, steps));
        }
        if self.log_cut.is_empty() && self.rng.chance(0.001) {
            for j in (0..3).filter(|&j| j != i) {
                self.log_cut.insert((i, j));
                if self.rng.chance(0.8) {
                    self.log_cut.insert((j, i));
                }
            }
            // Connections fail one by one: all others may still hear a leader its group lost.
            if self.rng.chance(0.5) {
                self.cut.clone_from(&self.log_cut);
            }
        } else if !self.log_cut.is_empty() && self.rng.chance(0.002) {
            self.cut.clear();
            self.log_cut.clear();
        }
        let cut = &self.log_cut;
        self.worlds.iter_mut().for_each(|w| w.set_cut(cut));
    }

    /// The faults end; so must everything they left.
    fn calm(&mut self) {
        self.chaos = false;
        self.cut.clear();
        self.log_cut.clear();
        self.worlds.iter_mut().for_each(World::no_faults);
        for _ in 0..AFTER {
            self.step();
        }
        assert!(self.sessions.iter().all(Vec::is_empty), "a session hangs");
    }
}

/// AC-9: no transaction is in doubt, no outcome kept, no lock held.
fn check_nothing_is_left(w: &mut World, what: &str) {
    let l = w.leader();
    let p = w.process(l);
    let mut s = p.state();
    assert_eq!(s.rep.kept_outcomes().count(), 0, "{what}: kept");
    let e = s.engine().expect("serves");
    assert_eq!(e.in_doubt().count(), 0, "{what}: in doubt");
    let id = e.begin(BeginOptions::new(Isolation::ReadCommitted));
    for k in 0..KEYS {
        let r = e.write(id, &session::key(k), Some(&session::value(1)), false);
        assert_eq!(r, Ok(Step::Done(())), "{what}: key {k} is locked");
    }
    e.rollback(id).unwrap();
}

/// What each deciding group made of its transactions, which every other part must have too.
fn outcomes(g: &Groups, seed: u64) -> BTreeMap<Branch, Option<Timestamp>> {
    let (mut decided, mut parts) = (BTreeMap::new(), vec![]);
    for w in &g.worlds {
        let mut open = BTreeMap::new();
        for (_, data) in w.truth.lock().unwrap().values() {
            if let Some(p) = pscale_txn::Prepare::decode(data) {
                open.insert(p.branch, p);
            } else if let Some(o) = pscale_txn::Outcome::decode(data) {
                let p = open.remove(&o.branch).expect("one outcome a prepare");
                parts.push((p, o.commit_ts));
            }
        }
    }
    for (p, ts) in parts.iter().filter(|(p, _)| p.branch == p.decider) {
        assert_eq!(decided.insert(p.branch, *ts), None, "decided twice");
    }
    for (p, ts) in &parts {
        // One whose decider never prepared has no record there: it aborted.
        let there = decided.get(&p.decider).copied().flatten();
        assert_eq!(*ts, there, "seed {seed}: {p:?}");
        assert!(
            ts.is_none_or(|ts| ts >= p.ts),
            "seed {seed}: {p:?} at {ts:?}"
        );
    }
    decided
}

/// Every version of every group, the keys of group `g` from `g * KEYS` on.
fn versions(g: &Groups) -> BTreeMap<u8, Chain> {
    let of = |(g, w)| {
        let all = super::versions(w).into_iter();
        all.map(move |(k, c)| (trip::global(g, k), c))
    };
    g.worlds.iter().enumerate().flat_map(of).collect()
}

/// A transaction that began after another was acknowledged, or its commit was read, has a
/// snapshot that sees it: on whichever machine, by whichever clock.
fn check_real_time(g: &Groups, seed: u64, truth: &BTreeMap<u8, Chain>) {
    let e = g.events.lock().unwrap();
    let history = g.history.lock().unwrap();
    let mut known: Vec<(u64, Timestamp)> = vec![];
    let made = |k: &u8, v: Option<u64>| truth[k].iter().find(|c| v.is_some() && c.1 == v);
    for &(at, i) in &e.told {
        let writes = history[i].writes.iter();
        known.extend(writes.filter_map(|(k, v)| Some((at, made(k, *v)?.0))));
    }
    known.extend((e.read.iter()).filter_map(|(at, k, v)| Some((*at, made(k, *v)?.0))));
    known.sort_unstable();
    let (mut known, mut newest) = (VecDeque::from(known), Timestamp::ZERO);
    for &(at, ts) in &e.snapshots {
        while let Some(&(when, commit)) = known.front()
            && when < at
        {
            newest = newest.max(commit);
            known.pop_front();
        }
        assert!(
            ts >= newest,
            "seed {seed}: at {at} {ts:?} misses {newest:?}"
        );
    }
}

fn run(seed: u64) -> Went {
    let mut g = Groups::new(seed);
    for _ in 0..NOISE {
        g.step();
    }
    g.calm();
    for (i, w) in g.worlds.iter_mut().enumerate() {
        check_nothing_is_left(w, &format!("seed {seed} group {i}"));
    }
    let decided = outcomes(&g, seed);
    let truth = versions(&g);
    {
        let mut h = g.history.lock().unwrap();
        for t in h.iter_mut() {
            if let Some(b) = t.branch {
                t.at = decided.get(&b).copied().flatten();
                g.went.spanned += u64::from(t.end == Some(Outcome::Committed));
                g.went.refused += u64::from(t.end == Some(Outcome::Failed));
                g.went.unknown += u64::from(t.end == Some(Outcome::Unknown));
            }
        }
        check(&h, false, seed, &truth);
    }
    check_real_time(&g, seed, &truth);
    for w in &mut g.worlds {
        scripted::the_log_goes_past_every_outcome(w, seed);
        let l = check_leader(w, seed);
        w.crash(l, 1_000);
        check_leader(w, seed);
        check_objects(w, seed);
        g.went.folds += w.counts().folds;
    }
    g.went
}

fn total(seeds: std::ops::Range<u64>) -> Went {
    let mut all = Went::default();
    for w in seeds.map(run) {
        all.crashes += w.crashes;
        all.spanned += w.spanned;
        all.refused += w.refused;
        all.unknown += w.unknown;
        all.lost += w.lost;
        all.folds += w.folds;
    }
    all
}

fn sweep(seeds: std::ops::Range<u64>) {
    let n = seeds.end - seeds.start;
    let all = total(seeds);
    assert!(all.spanned > 20 * n && all.folds > 10 * n, "{all:?}");
    assert!(all.refused > n && all.unknown > n / 2, "{all:?}");
    assert!(all.crashes > n && all.lost > 20 * n, "{all:?}");
}

sweeps! {
    sweep;
    spanning_seeds_0_to_19 0
    spanning_seeds_20_to_39 1
    spanning_seeds_40_to_59 2
    spanning_seeds_60_to_79 3
    spanning_seeds_80_to_99 4
    spanning_seeds_100_to_119 5
    spanning_seeds_120_to_139 6
    spanning_seeds_140_to_159 7
    spanning_seeds_160_to_179 8
    spanning_seeds_180_to_199 9
}

/// `SEEDS=200..1200 cargo test --release -p pscale-txn --test storage spanning -- --ignored`
#[test]
#[ignore = "a long sweep, run by hand"]
fn spanning_long_sweep() {
    let seeds = super::seeds();
    let (all, n) = (total(seeds.clone()), seeds.end - seeds.start);
    // A failure of this line is only a run too quiet.
    assert!(all.spanned > 20 * n, "{seeds:?}: {all:?}");
}

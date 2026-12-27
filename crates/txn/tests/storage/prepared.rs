//! AC-5: some of the clients' transactions span other groups, played by the world: it decides
//! each once its prepare is durable, tells whichever node serves, and goes on asking for some
//! outcomes while the group folds, purges and restarts.

use pscale_txn::{Branch, CommitRecord, LockMode, Outcome, Prepare, Standing, TxnParts};

use super::node::{Outcome as End, State};
use super::*;

/// What the other groups know.
#[derive(Debug, Default)]
pub struct Others {
    /// What was decided: the commit timestamp, or none. Never changed.
    pub decided: BTreeMap<Branch, Option<Timestamp>>,
    /// The parts that have not logged the outcome, by the branch that decides: they ask for it.
    asking: BTreeSet<Branch>,
    /// The log index of each outcome here.
    logged: BTreeMap<Branch, Index>,
    /// Snapshots taken before, which transactions bring from elsewhere: each may be new to this
    /// group. How many it took, and how many were too old.
    pub snapshots: Vec<Timestamp>,
    pub taken: u64,
    pub too_old: u64,
}

pub type Rest = Arc<Mutex<Others>>;

/// A part of the transaction elsewhere.
fn elsewhere(b: Branch) -> Branch {
    Branch { group: G + 1, ..b }
}

/// `b` in a transaction that this group decides, or another.
pub fn parts(b: Branch, here: bool) -> TxnParts {
    TxnParts {
        branch: b,
        decider: if here { b } else { elsewhere(b) },
        others: if here { vec![elsewhere(b)] } else { vec![] },
    }
}

impl Others {
    /// Decides a prepared transaction, unless it is: mostly to commit, at the timestamp here or
    /// at a later one of another group.
    pub fn decide(&mut self, b: Branch, ts: Timestamp, rng: &mut Entropy) -> Option<Timestamp> {
        *self.decided.entry(b).or_insert_with(|| {
            let later = rng.below(2) * rng.below(20_000);
            let ts = Timestamp::from_parts(ts.micros() + later, ts.logical());
            (!rng.chance(0.25)).then_some(ts)
        })
    }
}

/// One step of the world's part, on a node that serves.
pub fn step(s: &mut State, rest: &Rest, rng: &mut Entropy) {
    let o = &mut *rest.lock().unwrap();
    let told = std::mem::take(&mut s.telling);
    let told = told.into_iter().filter(|(_, id)| s.outcome(*id).is_none());
    s.telling = told.collect();
    let Some(e) = s.engine() else { return };
    // Whoever asks is told, by every leader, what was decided.
    for b in o.asking.iter().filter(|b| o.logged.contains_key(b)) {
        assert_eq!(e.standing(b), Standing::Decided(o.decided[b]), "{b:?}");
    }
    if rng.chance(0.01) {
        o.asking.pop_first();
    }
    let kept = e.kept_outcomes().map(|(_, k)| k.branch);
    let done: Vec<Branch> = kept.filter(|b| !o.asking.contains(b)).collect();
    done.iter().for_each(|b| e.release_outcome(b));
    let mut news = Vec::new();
    for (prepared_at, p) in e.in_doubt() {
        // Its client may be gone; then another group's leader decides.
        if !o.decided.contains_key(&p.branch) && !rng.chance(0.005) {
            continue;
        }
        news.push(Outcome {
            branch: p.branch,
            db: 10,
            prepared_at,
            commit_ts: o.decide(p.branch, p.ts, rng),
            others: p.others.clone(),
            keep_from: 0,
        });
    }
    for n in news {
        if s.telling.contains_key(&n.branch) || !rng.chance(0.2) {
            continue;
        }
        if !n.others.is_empty() {
            o.asking.insert(n.branch);
        }
        let b = n.branch;
        let id = s.log_outcome(n);
        s.telling.extend(id.map(|id| (b, id)));
    }
}

/// The faults are over: every other group has logged what it asked for.
pub fn calm(rest: &Rest) {
    rest.lock().unwrap().asking.clear();
}

/// Notes a record that the log has now.
pub fn applied(rest: &Rest, a: &Applied<'_>) {
    if let Some(o) = Outcome::decode(a.data) {
        rest.lock().unwrap().logged.insert(o.branch, a.index);
    }
}

/// A one-group commit, read as `record.rs` says it is written.
fn plain(mut b: &[u8]) -> CommitRecord {
    let mut take = |n: usize| {
        let (head, rest) = b.split_at(n);
        b = rest;
        head
    };
    let u32 = |b: &[u8]| u32::from_be_bytes(b.try_into().unwrap());
    let commit_ts = u64::from_be_bytes(take(8).try_into().unwrap());
    let n = u32(take(4));
    let writes = (0..n).map(|_| {
        let k = u32(take(4)) as usize;
        let key = Box::from(take(k));
        let v = u32(take(4));
        (key, (v != u32::MAX).then(|| Box::from(take(v as usize))))
    });
    CommitRecord {
        txn: 0,
        commit_ts: Timestamp::from_u64(commit_ts),
        writes: writes.collect(),
        filled: Default::default(),
    }
}

/// The commits of the log, those of other groups too where their outcome is, with everything a
/// prepared transaction locked untouched by others meanwhile.
pub fn commits<'a>(
    log: impl Iterator<Item = &'a (u64, Vec<u8>)>,
    commit: &mut impl FnMut(&CommitRecord),
) {
    let mut open: BTreeMap<Branch, Prepare> = BTreeMap::new();
    let free = |open: &BTreeMap<Branch, Prepare>, key: &[u8]| {
        for p in open.values() {
            let mode = p.locks.iter().find(|(k, _)| **k == *key).map(|l| l.1);
            let held = mode.is_some_and(|m| m.conflicts(LockMode::NoKeyUpdate));
            assert!(!held, "a write of {key:?}, locked by {p:?}");
        }
    };
    for (db, data) in log {
        if let Some(o) = Outcome::decode(data) {
            let p = open.remove(&o.branch).expect("one outcome a prepare");
            let made = o.commit_ts.map(|commit_ts| CommitRecord {
                txn: 0,
                commit_ts,
                writes: p.writes,
                filled: Default::default(),
            });
            made.iter().for_each(&mut *commit);
        } else if let Some(p) = Prepare::decode(data) {
            p.writes.iter().for_each(|(k, _)| free(&open, k));
            open.insert(p.branch, p);
        } else if *db != 0 {
            assert!(*db >= 10);
            let c = plain(data);
            c.writes.iter().for_each(|(k, _)| free(&open, k));
            commit(&c);
        }
    }
    let left: Vec<_> = open.keys().collect();
    assert!(left.is_empty(), "still in doubt: {left:?}");
}

/// Each install record names the first entry its folds lack: a prepare below its freeze whose
/// outcome came after the freeze, unless that was to abort and is in the log before the record.
/// Returns how many had to.
pub fn check_needs(w: &World) -> u64 {
    let log = w.truth.lock().unwrap();
    let ends: BTreeMap<Branch, (Index, bool)> = (log.iter())
        .filter_map(|(at, (_, data))| Some((at.0, Outcome::decode(data)?)))
        .map(|(at, o)| (o.branch, (at, o.commit_ts.is_some())))
        .collect();
    let prepares: Vec<(Index, Prepare)> = (log.iter())
        .filter_map(|(at, (_, data))| Some((at.0, Prepare::decode(data)?)))
        .collect();
    let mut had_to = 0;
    for (at, (db, data)) in log.iter() {
        let record = (*db == 0).then(|| Record::decode(data)).flatten();
        let Some(Record::Installed(i)) = record else {
            continue;
        };
        for (index, p) in prepares.iter().filter(|(x, _)| *x <= i.freeze_index) {
            let mut keys = (p.writes.iter().map(|w| &w.0)).chain(p.locks.iter().map(|l| &l.0));
            let bucket = |k: &[u8]| match k[..8] < db_of(3).to_be_bytes()[..] {
                true => 1,
                false => 2,
            };
            if !keys.any(|k| bucket(k) == i.bucket) {
                continue;
            }
            let (end, committed) = ends[&p.branch];
            // One with only locks here leaves nothing to lack once it ended.
            let lacks = committed && p.writes.iter().any(|(k, _)| bucket(k) == i.bucket);
            if end > at.0 || (end > i.freeze_index && lacks) {
                assert!(i.needs <= *index, "{i:?} forgets {index}, ended at {end}");
                had_to += 1;
            }
        }
    }
    had_to
}

/// Waits for the prepare of `id` and decides: how it ended for its client.
pub async fn decided(p: &node::Process, id: TxnId, b: Branch, rng: &mut Entropy) -> End {
    let end = p.outcome(id).await;
    if end != End::Committed {
        return end;
    }
    p.time.sleep(Duration::from_millis(rng.below(30))).await;
    let ts = match p.state().engine().map(|e| e.standing(&b)) {
        Some(Standing::Prepared(ts)) => ts,
        // Another leader has it now, or its outcome.
        _ => return End::Unknown,
    };
    let rest = p.state().rest.clone().expect("other groups");
    let made = rest.lock().unwrap().decide(b, ts, rng);
    if made.is_some() {
        End::Committed
    } else {
        End::Failed
    }
}

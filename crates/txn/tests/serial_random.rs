//! AC-65: SERIALIZABLE over groups of three nodes each (decision OQ-79), at random, with lost leaders and
//! messages lost, late and doubled.

mod groups;
mod serials;
mod three;

use std::collections::BTreeMap;

use groups::*;
use pscale_clock::Timestamp;
use serials::*;
use three::*;

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

const KEYS: u8 = 4;

type Version = (Timestamp, Option<u8>);

#[derive(Clone, Copy, Debug)]
enum Op {
    Read(usize, u8),
    Scan(usize, u8, u8),
    Write(usize, u8, Option<u8>),
    /// An insert that is taken back.
    Try(usize, u8),
}

struct Client {
    t: Session,
    todo: Vec<Op>,
    patience: u32,
}

impl Client {
    /// Goes on by one; whether it is over, as far as its session goes.
    fn go_on(&mut self, s: &mut Groups) -> bool {
        if self.t.failed.is_some() {
            return true;
        }
        self.patience -= 1;
        if self.patience == 0 {
            // It waits in a circle, or for a group without a leader.
            self.t.failed = Some(TxnError::NoSuchTxn);
            self.t.rollback(s);
            return true;
        }
        let done = match self.todo.last() {
            None => return self.t.commit(s),
            Some(&Op::Read(g, k)) => self.t.read(s, g, k).map(|r| r.is_some()),
            Some(&Op::Scan(g, a, b)) => self.t.scan(s, g, a, b).map(|r| r.is_some()),
            Some(&Op::Write(g, k, v)) => self.t.write(s, g, k, v).map(|r| r.is_some()),
            Some(&Op::Try(g, k)) => self.t.try_key(s, g, k).map(|r| r.is_some()),
        };
        if done == Ok(true) {
            self.todo.pop();
        }
        done.is_err()
    }
}

#[derive(Default, Debug)]
struct Tally {
    committed: usize,
    refused: usize,
    across: usize,
    lost: usize,
    unknown: usize,
}

fn random_op(r: &mut Entropy, groups: u64, v: u8) -> Op {
    let (g, k) = (r.below(groups) as usize, 1 + r.below(KEYS.into()) as u8);
    match r.below(11) {
        0..=3 => Op::Read(g, k),
        10 => Op::Try(g, k),
        4 | 5 => Op::Scan(g, k, KEYS + 1),
        6 => Op::Write(g, k, None),
        _ => Op::Write(g, k, Some(v)),
    }
}

/// One run; `faults`: leaders are lost and so are messages.
fn run(seed: u64, faults: bool, tally: &mut Tally) {
    let mut r = Entropy::new(seed);
    let groups = 2 + r.below(2);
    let mut s = Groups::new(groups);
    let mut open: Vec<Client> = vec![];
    let mut over: Vec<Session> = vec![];
    let mut number = 0u8;
    let mut heals = 0;
    let mut cut = None;
    for step in 0..900u64 {
        if step < 250 && open.len() < 4 && r.below(4) == 0 && number < 60 {
            number += 1;
            // Now and then one at a lower level, which nobody is promised anything about.
            let level = [SER, SER, SER, SER, RR, RC][r.below(6) as usize];
            let mut t = Session::at(level, number.into(), groups as usize);
            t.read_only = r.below(8) == 0;
            let n = 1 + r.below(5);
            let ops = (0..n).map(|_| random_op(&mut r, groups, number));
            let todo = ops
                .filter(|o| !(t.read_only && matches!(o, Op::Write(..) | Op::Try(..))))
                .collect();
            open.push(Client {
                t,
                todo,
                patience: 300,
            });
        }
        for c in &mut open {
            if r.below(3) > 0 && c.go_on(&mut s) {
                // Its node goes on naming it until it is over.
                c.patience = 0;
            }
        }
        over.extend(open.extract_if(.., |c| c.patience == 0).map(|c| c.t));
        if faults && step < 250 && r.below(60) == 0 && heals == 0 {
            let g = r.below(groups) as usize;
            if let Some(l) = s.leader(g) {
                s.cut(g, l);
                heals = step + 40 + r.below(300);
                cut = Some((g, l));
            }
        }
        if heals == step && heals > 0 {
            let (g, l) = cut.take().expect("cut before");
            tally.lost += usize::from(s.leader(g) != Some(l));
            s.heal();
            heals = 0;
        }
        s.step_with(|_, _| match r.below(12) {
            0 if faults => vec![],
            1 => vec![r.below(12)],
            2 => vec![0, r.below(20)],
            _ => vec![0],
        });
    }
    s.kept.clear();
    s.steps(1_300);
    assert!(open.is_empty(), "seed {seed}");
    check(&mut s, &over, seed, tally);
    s.check_clean(&[1, 2, 3, 4]);
}

/// Nobody else at SERIALIZABLE committed a change of what one that committed read, between its snapshot and
/// its commit; and it is there whole.
fn check(s: &mut Groups, all: &[Session], seed: u64, tally: &mut Tally) {
    let groups = s.g.len();
    let mut rows: BTreeMap<(usize, u8), Vec<Version>> = BTreeMap::new();
    for g in 0..groups {
        for k in 1..=KEYS {
            rows.insert((g, k), versions(s, g, k));
        }
    }
    // Whose a deletion is one cannot see: one that such a writer may have made does not count.
    let by_lower = |g: usize, k: u8, (_, v): &Version| {
        let mut lower = all.iter().filter(|t| t.level != SER);
        lower.any(|t| t.writes.contains(&(g, k, *v)))
    };
    for t in all {
        let end = t.end(s).unwrap_or(End::Unknown);
        // Its own value tells its versions, and so its commit timestamp; a delete's do not.
        let mine = |v: &Version| v.1 == Some(t.number as u8);
        let at = rows.values().flatten().find(|v| mine(v)).map(|v| v.0);
        match end {
            End::Aborted(e) => {
                assert_eq!(at, None, "seed {seed}: {} said {e:?}", t.number);
                tally.refused += 1;
                continue;
            }
            End::Unknown => tally.unknown += 1,
            End::Committed => tally.committed += 1,
        }
        let puts = t.writes.iter().any(|w| w.2.is_some());
        assert!(
            end == End::Unknown || !puts || at.is_some(),
            "seed {seed}: {} is lost",
            t.number
        );
        let ts = match at {
            Some(ts) => ts,
            None if t.writes.is_empty() => t.snapshot.unwrap_or_default(),
            None => continue,
        };
        for (g, k, v) in &t.writes {
            let there = rows[&(*g, *k)].iter().any(|r| r == &(ts, *v));
            assert!(
                there,
                "seed {seed}: {} is not whole at {ts:?}: {:?}",
                t.number, t.writes
            );
        }
        tally.across += usize::from(t.wrote.len() > 1);
        if t.level != SER {
            continue;
        }
        let first = t.snapshot.unwrap_or_default();
        for (g, k, seen) in &t.seen {
            let row = &rows[&(*g, *k)];
            let saw = row.iter().rfind(|r| r.0 <= first).and_then(|r| r.1);
            assert_eq!(
                saw, *seen,
                "seed {seed}: {} read key {k} of group {g}",
                t.number
            );
            // Writers at lower levels heed nobody's reads, as in Postgres.
            let between = row.iter().filter(|r| r.0 > first && r.0 < ts);
            let ours = between.filter(|r| !by_lower(*g, *k, r)).count();
            assert_eq!(
                ours, 0,
                "seed {seed}: {} at {ts:?} read key {k} of group {g}: {row:?}",
                t.number
            );
        }
    }
}

fn sweep(seeds: std::ops::Range<u64>, faults: bool) -> Tally {
    let mut tally = Tally::default();
    seeds.for_each(|seed| run(seed, faults, &mut tally));
    tally
}

#[test]
fn whoever_commits_saw_the_newest() {
    let t = sweep(0..60, false);
    assert!(
        t.committed > 600 && t.across > 100 && t.refused > 100 && t.unknown == 0,
        "{t:?}"
    );
}

#[test]
fn and_so_it_is_with_leaders_and_messages_lost() {
    let t = sweep(1_000..1_060, true);
    assert!(
        t.committed > 400 && t.across > 80 && t.lost > 60 && t.unknown > 0,
        "{t:?}"
    );
}

/// `SEEDS=a..b`, 1,000 of each kind without it.
#[test]
#[ignore = "minutes; scripts and nightly runs ask for it"]
fn long() {
    let range = std::env::var("SEEDS").unwrap_or("0..1000".into());
    let (a, b) = range.split_once("..").expect("a..b");
    let range = a.parse().expect("a number")..b.parse().expect("a number");
    for faults in [false, true] {
        let t = sweep(range.clone(), faults);
        assert!(t.committed > t.refused, "{t:?}");
    }
}

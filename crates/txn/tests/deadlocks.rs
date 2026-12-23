//! AC-10 over random schedules: who fails was in a deadlock, and no deadlock lasts.

mod groups;
mod three;
mod txns;

use std::collections::BTreeMap;

use groups::*;
use pscale_sim::Entropy;
use txns::*;

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

/// What the random schedules know of the waits, apart from the engines.
#[derive(Default)]
struct Truth {
    holds: BTreeMap<(usize, u8), u64>,
    /// Where each waits, and since when.
    waits: BTreeMap<u64, ((usize, u8), u64)>,
}

impl Truth {
    fn in_cycle(&self, n: u64) -> bool {
        let (mut next, mut seen) = (vec![n], vec![]);
        while let Some(t) = next.pop() {
            let Some((at, since)) = self.waits.get(&t) else {
                continue;
            };
            let ahead = self.waits.iter();
            let ahead = ahead.filter(|(_, (k, s))| k == at && s < since);
            for b in ahead.map(|(b, _)| *b).chain(self.holds.get(at).copied()) {
                if b == n {
                    return true;
                }
                if !seen.contains(&b) {
                    seen.push(b);
                    next.push(b);
                }
            }
        }
        false
    }
}

/// Between them the schedules' victims, and those of all that gave a wait up.
fn schedule(seed: u64, big: bool) -> usize {
    let mut r = Entropy::new(seed);
    let groups = 2 + r.below(if big { 3 } else { 2 });
    let (ordered, gives_up) = (seed.is_multiple_of(4), seed.is_multiple_of(3));
    let what = format!("seed {seed}, ordered {ordered}, gives up {gives_up}");
    let mut s = Groups::new(groups);
    s.random = Entropy::new(seed);
    // One in two lets go of what it has and takes it again: its waiters' waits go on meanwhile.
    let lets_go = !ordered && seed.is_multiple_of(2);
    s.fate = match seed % 5 {
        0 => |_| vec![0],
        1 | 2 => |r| vec![r.below(30)],
        // Late, twice, or not at all.
        _ => |r| match r.below(12) {
            0 => vec![],
            1 => vec![r.below(4), r.below(9)],
            _ => vec![r.below(4)],
        },
    };
    let count = if big { 4 + r.below(6) } else { 2 + r.below(4) };
    s.kept = (0..count).map(name).collect();
    let mut txns = Txns::default();
    let mut truth = Truth::default();
    let keys = 1 + r.below(2);
    let mut plans: BTreeMap<u64, Vec<(usize, u8)>> = BTreeMap::new();
    for n in 0..count {
        let wants = 2 + r.below(4);
        let mut plan: Vec<_> = (0..wants)
            .map(|_| (r.below(groups) as usize, r.below(keys) as u8 + 1))
            .collect();
        if ordered {
            plan.sort_unstable();
            plan.reverse();
        }
        plans.insert(n, plan);
    }
    let (mut victims, mut checks) = (0, BTreeMap::new());
    let mut saved = BTreeMap::new();
    // What each may let go of, by the savepoint before it.
    let mut had: BTreeMap<u64, Vec<(usize, u8, u32)>> = BTreeMap::new();
    // When each was last in a cycle: one may be broken by who gives up as the victim is found.
    let mut cycles: BTreeMap<u64, u64> = BTreeMap::new();
    let mut since: BTreeMap<u64, u64> = BTreeMap::new();
    while !plans.is_empty() {
        s.step();
        let now = s.steps;
        assert!(now < 60_000, "{what}: still waiting {:?}", truth.waits);
        for (g, id) in std::mem::take(&mut s.victims) {
            let n = txns.of(g, id);
            let last = cycles.get(&n).is_some_and(|at| now - at < 60);
            assert!(!ordered, "{what}: {n} fails, though nobody can deadlock");
            assert!(
                truth.in_cycle(n) || gives_up && last,
                "{what}: {n} fails for nothing"
            );
            victims += 1;
            plans.remove(&n);
            truth.waits.remove(&n);
            truth.holds.retain(|_, h| *h != n);
            txns.end(&mut s, n);
        }
        let live: Vec<u64> = plans.keys().copied().collect();
        for n in live {
            let waits = truth.waits.get(&n).copied();
            if waits.is_none() && r.below(4) > 0 {
                continue;
            }
            if waits.is_some() && gives_up && r.below(150) == 0 {
                // Its statement fails, and the session goes on with another.
                let ((g, _), _) = truth.waits.remove(&n).unwrap();
                let id = txns.0[&n][&g].id;
                s.rep(g).engine().unwrap().cancel_wait(id);
                plans.get_mut(&n).unwrap().pop();
                continue;
            }
            if waits.is_none() && lets_go && r.below(3) == 0 {
                let Some((g, k, sp)) = had.get_mut(&n).and_then(Vec::pop) else {
                    continue;
                };
                let id = txns.0[&n][&g].id;
                s.rep(g).engine().unwrap().rollback_to(id, sp).unwrap();
                assert_eq!(truth.holds.remove(&(g, k)), Some(n), "{what}");
                plans.get_mut(&n).unwrap().push((g, k));
                continue;
            }
            let Some(&(g, k)) = plans[&n].last() else {
                plans.remove(&n);
                truth.holds.retain(|_, h| *h != n);
                txns.end(&mut s, n);
                continue;
            };
            let id = part(&mut s, txns.0.entry(n).or_default(), n, g).id;
            if waits.is_none() {
                let sp = s.rep(g).engine().unwrap().savepoint(id).unwrap();
                saved.insert(n, sp);
            }
            if !txns.write(&mut s, n, g, k) {
                truth.waits.remove(&n);
                if truth.holds.insert((g, k), n).is_none() {
                    had.entry(n).or_default().push((g, k, saved[&n]));
                }
                plans.get_mut(&n).unwrap().pop();
            } else if waits.is_none() {
                truth.waits.insert(n, ((g, k), now * 100 + n));
                checks.insert(n, now + 1 + r.below(12));
            } else if checks.get(&n) == Some(&now) && txns.check(&mut s, n, g).is_err() {
                assert!(truth.in_cycle(n) && !ordered, "{what}: {n} here");
                plans.remove(&n);
                truth.waits.remove(&n);
                truth.holds.retain(|_, h| *h != n);
                txns.end(&mut s, n);
            }
        }
        since.retain(|n, _| truth.in_cycle(*n));
        for n in plans.keys().filter(|n| truth.in_cycle(**n)) {
            cycles.insert(*n, now);
            // With nothing lost or late, one goes soon after the last has waited for its timeout, or
            // half a second later if it had promised to stay for another cycle's sake.
            let began = since.entry(*n).or_insert(now);
            assert!(
                !seed.is_multiple_of(5) || now - *began < if big { 400 } else { 160 },
                "{what}: {n} since {began}"
            );
        }
    }
    victims
}

/// Every deadlock ends, by a victim that was in it, and only one; a chain of waits has none.
#[test]
fn random_schedules_lose_only_who_deadlocks() {
    let victims: usize = (0..4_000).map(|seed| schedule(seed, false)).sum();
    assert!(victims > 400, "only {victims}");
}

/// The same with up to nine transactions over up to four groups. Two seeds more once found one that
/// had promised not to be the victim fail for a cycle here, and an attempt that never got more time.
#[test]
fn random_schedules_of_many_lose_only_who_deadlocks() {
    let seeds = (0..2_000).chain([18_043, 29_962]);
    let victims: usize = seeds.map(|seed| schedule(seed, true)).sum();
    assert!(victims > 1_000, "only {victims}");
}

//! AC-134 and AC-135, scripted on the simulated group without its faults: how far the log is let
//! go, and what a group that starts again from the rest of it knows.

use super::*;

/// The bucket the scripts keep busy, by a key of it, and the other.
const BUSY: (u64, u8) = (1, 0);
const IDLE: (u64, u8) = (2, 3);

/// Commits a write of `k` on whichever node serves.
fn put(w: &mut World, k: u8, tag: u64) {
    let l = w.leader();
    let c = Client::new(w.process(l), Entropy::new(tag), tag);
    let end = w.block_on(c.put(k));
    assert_eq!(end, Some(node::Outcome::Committed), "node {l}");
}

/// The storage records in the log so far, with their indexes.
fn records(w: &World) -> Vec<(Index, Record)> {
    let truth = w.truth.lock().unwrap();
    let ours = truth.iter().filter(|(_, (db, _))| *db == 0);
    ours.map(|((i, _), (_, data))| (*i, Record::decode(data).unwrap()))
        .collect()
}

/// The log each running node keeps: its first index and its last.
fn logs(w: &World) -> Vec<(Index, Index)> {
    let log = |i| {
        let p = w.process(i);
        let s = p.state();
        let raft = s.node.as_ref()?.raft(w.cell.group)?;
        Some((raft.first_index(), raft.last_index()))
    };
    (0..3).filter_map(log).collect()
}

/// AC-5: once every outcome is told, a few more commits and folds let the log go past all of them
/// and their prepares, those with locks only too.
pub fn the_log_goes_past_every_outcome(w: &mut World, seed: u64) {
    let last = {
        let log = w.truth.lock().unwrap();
        let of_others = log.iter().filter(|(_, (_, d))| {
            pscale_txn::Outcome::decode(d).is_some() || pscale_txn::Prepare::decode(d).is_some()
        });
        of_others.map(|(at, _)| at.0).max().unwrap_or(0)
    };
    for tag in 0..400 {
        if logs(w).iter().all(|l| l.0 > last) {
            return;
        }
        put(w, [BUSY.1, IDLE.1][tag as usize % 2], (1 << 40) + tag);
    }
    panic!("seed {seed}: {:?} kept, past {last}", logs(w));
}

/// Kills every process at once and lets them start again.
fn restart(w: &mut World) {
    for i in 0..3 {
        w.crash(i, 10);
    }
    for _ in 0..20 {
        w.step();
    }
}

#[test]
fn a_busy_bucket_lets_the_log_go_beside_an_idle_one() {
    let mut w = World::quiet(1);
    // The idle bucket has files, and a compaction its leader began and did not end.
    let mut tag = 0;
    let unfinished = loop {
        tag += 1;
        put(&mut w, IDLE.1, tag);
        let begun = |r: &[(Index, Record)]| {
            r.iter().rev().find_map(|(i, r)| match r {
                Record::Compact { bucket, .. } if *bucket == IDLE.0 => Some(*i),
                _ => None,
            })
        };
        if let Some(at) = begun(&records(&w)) {
            break at;
        }
        assert!(tag < 1_000, "never compacted");
    };
    let l = w.leader();
    w.crash(l, 500);
    // From now on only the other one is written to; what the first has in memory gets old.
    for _ in 0..300 {
        tag += 1;
        put(&mut w, BUSY.1, tag);
    }
    for _ in 0..3_000 {
        w.step();
    }
    let all = records(&w);
    let installs = all
        .iter()
        .filter(|(_, r)| matches!(r, Record::Installed(_)));
    let newest = installs.map(|(i, _)| *i).max().unwrap();
    let freezes = all.iter().filter_map(|(i, r)| match r {
        Record::Freeze { bucket, .. } if *bucket == BUSY.0 => Some(*i),
        _ => None,
    });
    let frozen: Vec<Index> = freezes.collect();
    assert!(frozen.len() > 10);
    for (first, last) in logs(&w) {
        assert!(first > unfinished, "held by the compaction at {unfinished}");
        // What an install record lets go is what was not needed when it was made: the log keeps
        // the entries since the one before it.
        let before = frozen[frozen.len() - 2];
        assert!(
            first > before,
            "{first}..{last} kept, frozen at {frozen:?}, told at {newest}"
        );
    }
    restart(&mut w);
    check_leader(&mut w, 1);
}

#[test]
fn a_group_that_starts_again_with_a_lagging_clock_stays_above_what_it_let_go() {
    let mut w = World::quiet(2);
    w.set_skew(Duration::from_secs(30));
    for tag in 1..200 {
        put(&mut w, [BUSY.1, IDLE.1][tag as usize % 2], tag);
    }
    // Then nothing newer than the install record says how far the clock had come.
    for _ in 0..500 {
        w.step();
    }
    let newest = versions(&w)
        .values()
        .filter_map(|c| Some(c.last()?.0))
        .max();
    restart(&mut w);
    w.set_skew(Duration::ZERO);
    let l = w.leader();
    let p = w.process(l);
    let mut s = p.state();
    let e = s.engine().unwrap();
    let id = e.begin(BeginOptions::new(Isolation::RepeatableRead));
    assert!(Some(e.view(id).unwrap().ts()) >= newest);
    e.rollback(id).unwrap();
    drop(s);
    put(&mut w, BUSY.1, 500);
    let after = versions(&w)[&BUSY.1].last().unwrap().0;
    assert!(Some(after) > newest);
    check_leader(&mut w, 2);
}

/// Gives a transaction on the leader the snapshot `ts` of the busy bucket's database.
fn give(w: &mut World, ts: Timestamp, read_only: bool) -> Result<(), TxnError> {
    let l = w.leader();
    let p = w.process(l);
    w.block_on(async move {
        let mut o = BeginOptions::new(Isolation::RepeatableRead);
        o.read_only = read_only;
        let id = p.state().engine().unwrap().begin(o);
        loop {
            let r = p.state().engine().unwrap().snapshot_at(id, 10, ts);
            match r {
                Ok(Memory::Below(b)) => p.load(b.bucket).await.unwrap(),
                r => {
                    p.state().engine().unwrap().rollback(id).unwrap();
                    return r.map(|_| ());
                }
            }
        }
    })
}

/// A transaction of a spread database comes to the leader, which keeps what others may need from
/// then on.
fn reach(w: &mut World) {
    let l = w.leader();
    let p = w.process(l);
    let mut s = p.state();
    let e = s.engine().unwrap();
    let id = e.begin(BeginOptions::new(Isolation::RepeatableRead));
    let _ = e.snapshot_at(id, pscale_txn::SPREAD, Timestamp::ZERO);
    e.rollback(id).unwrap();
}

/// AC-18: what is kept for snapshots that may never come goes before commits are refused.
#[test]
fn versions_kept_for_snapshots_give_way_at_half_the_memory() {
    let max = 6_000;
    let mut w = World::keeping(4, Duration::from_secs(3_600));
    w.cell.txn.memtable_max_bytes = max;
    restart(&mut w);
    reach(&mut w);
    let bytes = |w: &mut World| {
        let l = w.leader();
        w.process(l).state().engine().unwrap().memory_bytes()
    };
    let mut most = 0;
    // Each must commit.
    for tag in 1..400 {
        put(&mut w, BUSY.1, tag);
        most = most.max(bytes(&mut w));
        if tag == 20 {
            let early = versions(&w)[&BUSY.1][5].0;
            assert_eq!(give(&mut w, early, false), Ok(()));
        }
    }
    assert!(most > max / 3, "{most} bytes at most: nothing was kept");
    let early = versions(&w)[&BUSY.1][5].0;
    assert_eq!(give(&mut w, early, false), Err(TxnError::SnapshotTooOld));
}

/// AC-18: a compaction that runs may drop what is below its horizon, before any manifest says so.
#[test]
fn a_snapshot_below_the_horizon_of_a_running_compaction_is_refused() {
    let mut w = World::keeping(5, Duration::ZERO);
    // Until the first fold is in: no compaction has run, so no manifest has a horizon.
    let installed =
        |r: &(Index, Record)| matches!(&r.1, Record::Installed(i) if i.bucket == BUSY.0);
    for tag in 1.. {
        put(&mut w, BUSY.1, tag);
        if records(&w).iter().any(installed) {
            break;
        }
    }
    let compacts = |r: &(Index, Record)| matches!(r.1, Record::Compact { .. });
    assert!(!records(&w).iter().any(compacts));
    let l = w.leader();
    let work = {
        let p = w.process(l);
        let mut s = p.state();
        s.rep.fold_work(BUSY.0).unwrap()
    };
    let all = &versions(&w)[&BUSY.1];
    let (early, newest) = (all[0].0, all.last().unwrap().0);
    assert!(work.oldest.is_none_or(|o| o > early));
    assert_eq!(give(&mut w, early, true), Err(TxnError::SnapshotTooOld));
    assert_eq!(give(&mut w, newest, true), Ok(()));
}

/// AC-18.
#[test]
fn a_leader_started_from_the_rest_of_the_log_refuses_a_snapshot_it_cannot_check() {
    let mut w = World::keeping(3, Duration::from_secs(3_600));
    reach(&mut w);
    for tag in 1..300 {
        put(&mut w, BUSY.1, tag);
    }
    let all = &versions(&w)[&BUSY.1];
    let (early, newest) = (all[100].0, all.last().unwrap().0);
    // It keeps for an hour what a snapshot may need.
    assert_eq!(give(&mut w, early, false), Ok(()));
    // Until every commit is folded and out of the log.
    for _ in 0..5_000 {
        w.step();
    }
    let last = {
        let log = w.truth.lock().unwrap();
        let commits = log.iter().filter(|(_, (db, _))| *db != 0);
        commits.map(|(at, _)| at.0).max().unwrap()
    };
    let firsts: Vec<Index> = logs(&w).iter().map(|l| l.0).collect();
    assert!(
        firsts.iter().all(|f| *f > last),
        "{firsts:?}, to be past {last}"
    );
    restart(&mut w);
    // The files hold every version, and memory cannot say who changed what since.
    assert_eq!(give(&mut w, early, true), Ok(()));
    assert_eq!(give(&mut w, early, false), Err(TxnError::SnapshotTooOld));
    assert_eq!(give(&mut w, newest, false), Ok(()));
}

//! The folder when leaders stop and requests fail (AC-128, AC-132).

mod group;

use group::{Group, HOUR, Job, NODES, Ran, eager, rows};
use pscale_blob::Op;
use pscale_bucket::ManifestError;
use pscale_bucket::manifest::MAX_FOLDS;
use pscale_fold::{FoldError, Folder, Settings, maintain};
use pscale_sst::zone::NoZones;
use std::ops::RangeInclusive;
use std::time::Duration;

/// Compactions that fail hold up no fold: the group still learns of each, lets go of its log,
/// and the files of the tries that failed go too. They are tried again ever later.
#[test]
fn failing_compactions_stop_no_fold_and_leave_nothing() {
    let mut settings = eager();
    settings.policy.l0_files_max = 1_000;
    failing_compactions(settings, 4..=10);
}

/// AC-486: once commits wait for it, a merge is tried again each minute, which is every third round.
#[test]
fn failing_compactions_that_are_late_are_tried_each_minute() {
    failing_compactions(eager(), 60..=70);
}

fn failing_compactions(settings: Settings, tries: RangeInclusive<u32>) {
    let g = Group::new(settings.clone());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 60));
    g.maintain(0, &mut f).unwrap();
    // The bytes of an input are damaged.
    let damaged = f.manifest().unwrap().set.ssts[0].id;
    let damaged = pscale_bucket::store::sst_key(group::BUCKET, damaged);
    let bytes = g.store.peek(&damaged).unwrap();
    g.store.poke(&damaged, vec![0; bytes.len()].into());
    let late = settings.policy.l0_files_max < 1_000;
    let (mut failed, folds) = (0, 2 * MAX_FOLDS as u32);
    for i in 0..folds {
        g.commit(0, &rows(i, 2));
        let puts = g.served(Op::Put);
        match g.maintain(0, &mut f) {
            Ok(next) => assert!(next.is_some(), "it says when to come back"),
            Err(e) => {
                assert!(matches!(e, FoldError::Sst(_)), "{e}");
                failed += 1;
            }
        }
        assert_eq!(g.nodes[0].frozen(), 0);
        assert!(g.served(Op::Put) <= puts + 3 + 2 * 60, "one try at most");
        g.nodes[1].catch_up();
        assert_eq!(g.nodes[1].frozen(), 0, "the group learnt of the fold");
        assert!(g.nodes[1].ledger().claims().count() <= 1);
        g.advance(Duration::from_secs(20));
    }
    assert!(tries.contains(&failed), "{failed} tries in {folds} rounds");
    g.store.poke(&damaged, bytes);
    g.advance(2 * HOUR);
    g.maintain(0, &mut f).unwrap();
    // The merges that were late come one after the other, then their inputs go.
    let rest = (0..4).find(|_| {
        g.advance(2 * HOUR);
        g.maintain(0, &mut f).unwrap().is_none()
    });
    assert!(rest.is_some_and(|n| n < 1 || late), "{rest:?}");
    g.assert_reads(0, g.now());
    let named = f.manifest().unwrap().set.ssts.len();
    assert_eq!(g.objects().len(), named, "objects left");
}

/// A leader whose requests fail, for a while and at any of them, goes on where it was.
#[test]
fn a_leader_whose_requests_fail_tries_again() {
    let survives = |n: i64, count: i64, after: bool, indexed: bool| {
        let what = format!("{count} fail from {n}, after: {after}, indexed: {indexed}");
        let g = Group::new(eager());
        if indexed {
            g.want(&[2, 3]);
        }
        g.elect(0);
        g.due(0, true);
        let mut f = g.folder(0);
        g.commit(0, &rows(0, 60));
        g.maintain(0, &mut f).unwrap();
        g.commit(0, &rows(60, 60));
        if indexed {
            g.want(&[3, 4]);
        }
        g.nodes[0].gate.fail_at(n, count, after);
        let first = g.maintain(0, &mut f);
        if !g.nodes[0].gate.reached() {
            first.unwrap();
            return false;
        }
        g.nodes[0].gate.resume();
        g.assert_reads(0, g.now());
        for i in 0..2 {
            g.commit(0, &rows(120 + i, 1));
            g.maintain(0, &mut f)
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            g.assert_whole(&f);
            g.assert_reads(0, g.now());
            g.advance(2 * HOUR);
        }
        let next = g.maintain(0, &mut f).unwrap();
        assert_eq!(next, None, "{what}: nothing left to come back for");
        g.assert_no_more(&f, &what);
        let usable = g.usable(f.manifest().unwrap());
        assert_eq!(usable.len(), if indexed { 2 } else { 0 }, "{what}");
        assert_eq!(g.nodes[0].ledger().holds(), None, "{what}");
        true
    };
    for after in [false, true] {
        for count in [1, 9] {
            for (indexed, least) in [(false, 8), (true, 14)] {
                let stopped = (0..).take_while(|&n| survives(n, count, after, indexed));
                let n = stopped.count();
                assert!(n > least, "{n} requests");
            }
        }
    }
}

/// What a dead leader folded is reported even if its successor cannot fold.
#[test]
fn a_leader_that_cannot_fold_reports_what_is_folded() {
    let g = Group::new(Settings::default());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 20));
    g.nodes[0].gate.stop_at(2, true);
    let mut job: Job<'_> = Box::pin(maintain(&g.nodes[0], &mut f));
    assert!(matches!(g.until_stopped(0, &mut job), Ran::Stopped));
    drop(job);
    g.elect(1);
    g.due(1, true);
    g.commit(1, &rows(20, 20));
    // Its first GET and the settling write pass, no fold does.
    g.nodes[1].gate.fail_at(2, 1_000, false);
    let mut f = g.folder(1);
    g.maintain(1, &mut f).unwrap_err();
    g.nodes[2].catch_up();
    assert!(g.nodes[2].ledger().folded() > 0);
    assert_eq!(g.nodes[2].frozen(), 1);
}

/// A manifest without a fold the group already dropped its memory for is refused.
#[test]
fn a_manifest_older_than_the_groups_log_is_refused() {
    let g = Group::new(Settings::default());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 20));
    g.maintain(0, &mut f).unwrap();
    let key = pscale_bucket::store::manifest_key(group::BUCKET);
    let old = g.store.peek(&key).unwrap();
    g.commit(0, &rows(20, 20));
    g.maintain(0, &mut f).unwrap();
    g.store.poke(&key, old);
    g.elect(1);
    g.due(1, true);
    g.commit(1, &rows(40, 20));
    let mut f = g.folder(1);
    let puts = g.served(Op::Put);
    let r = g.maintain(1, &mut f);
    assert!(
        matches!(r, Err(FoldError::Manifest(ManifestError::Regressed))),
        "{r:?}"
    );
    assert!(g.nodes[1].view().is_none());
    assert_eq!(g.served(Op::Put), puts);
}

/// A tenure has one folder a bucket.
#[test]
fn a_second_folder_of_a_tenure_is_refused() {
    let g = Group::new(Settings::default());
    g.elect(0);
    drop(g.folder(0));
    assert!(matches!(g.try_folder(0), Err(FoldError::Taken)));
    g.elect(0);
    assert!(g.try_folder(0).is_ok());
}

/// What happened to a leader stopped between two requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    /// Killed: the next leader finds what it left.
    Killed,
    /// Paused: it goes on once the next leader is elected, before that one wrote anything.
    BeforeNext,
    /// Paused: it goes on once the next leader folded and compacted.
    AfterNext,
    /// Its node is elected again meanwhile, and the old job goes on beside the new one.
    Again,
}

/// Stops a leader at its `n`-th request of a fold and a compaction, lets its `fate` happen, then
/// kills the second leader after a purge. False if there is no `n`-th request.
fn survives(n: i64, after: bool, fate: Fate, indexed: bool) -> bool {
    let what = format!("stopped at {n}, after: {after}, {fate:?}, indexed: {indexed}");
    let g = Group::new(eager());
    (0..NODES).for_each(|n| g.due(n, true));
    g.elect(0);
    let mut old = g.folder(0);
    g.commit(0, &rows(0, 60));
    if indexed {
        g.want(&[2, 3]);
    }
    g.maintain(0, &mut old).unwrap();
    if indexed {
        // Drops one and builds one, after a fold with seals.
        g.want(&[3, 4]);
    }
    g.commit(0, &rows(60, 60));
    g.nodes[0].gate.stop_at(n, after);
    let mut job: Job<'_> = Box::pin(maintain(&g.nodes[0], &mut old));
    if let Ran::Done(r) = g.until_stopped(0, &mut job) {
        r.unwrap();
        return false;
    }
    let finish = |mut job: Job<'_>| {
        g.nodes[0].gate.resume();
        // Fenced, out-raced or out of its term, as it happens: what counts is what it leaves.
        let _ = g.run(&mut job);
    };
    // The deposed leader hears nothing of the new term but through its own requests.
    g.elect(1);
    g.commit(1, &rows(120, 60));
    let mut f1 = g.folder(1);
    let round = |n: usize, f: &mut Folder<NoZones>| {
        g.maintain(n, f).unwrap_or_else(|e| panic!("{what}: {e}"));
        g.assert_whole(f);
        g.assert_reads(n, g.now());
    };
    match fate {
        Fate::Killed => {
            drop(job);
            round(1, &mut f1);
        }
        Fate::BeforeNext => {
            finish(job);
            round(1, &mut f1);
        }
        Fate::AfterNext => {
            round(1, &mut f1);
            finish(job);
            round(1, &mut f1);
        }
        Fate::Again => {
            round(1, &mut f1);
            g.elect(0);
            let mut f0 = g.folder(0);
            g.nodes[0].gate.resume();
            g.commit(0, &rows(180, 20));
            round(0, &mut f0);
            finish(job);
            g.commit(0, &rows(200, 20));
            round(0, &mut f0);
        }
    }
    let first = g.first();
    // A node that lost its memory leads next, from what the log still holds.
    g.restart(2);
    g.due(2, true);
    g.elect(2);
    let mut f2 = g.folder(2);
    round(2, &mut f2);
    g.advance(2 * HOUR);
    round(2, &mut f2);
    g.assert_no_more(&f2, &what);
    let usable = g.usable(f2.manifest().unwrap());
    assert_eq!(usable.len(), if indexed { 2 } else { 0 }, "{what}");
    assert!(first > 1, "{what}: nothing purged");
    true
}

#[test]
fn a_leader_stopped_anywhere_loses_and_leaks_nothing() {
    for fate in [Fate::Killed, Fate::BeforeNext, Fate::AfterNext, Fate::Again] {
        for after in [false, true] {
            for (indexed, least) in [(false, 8), (true, 14)] {
                let stopped = (0..).take_while(|&n| survives(n, after, fate, indexed));
                let n = stopped.count();
                assert!(n > least, "{n} requests");
            }
        }
    }
}

#[test]
fn a_fenced_leader_says_so() {
    let g = Group::new(eager());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 20));
    g.elect(1);
    g.due(1, true);
    let mut f1 = g.folder(1);
    g.maintain(1, &mut f1).unwrap();
    let r = g.maintain(0, &mut f);
    assert!(
        matches!(r, Err(FoldError::Manifest(ManifestError::Fenced(_)))),
        "{r:?}"
    );
}

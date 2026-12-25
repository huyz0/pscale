//! The folder at its limits: work repeated, work that helps nothing, and a leadership over.

mod group;

use group::{BUCKET, Group, HOUR, eager, key, rows, ts};
use pscale_blob::Op;
use pscale_bucket::{Manifest, Retired};
use pscale_fold::compact::{Policy, l0_files};
use pscale_fold::{FoldError, Folder, Host, Settings, later};
use pscale_sst::KeyRange;
use pscale_sst::zone::NoZones;
use std::time::Duration;

/// Folds `n`'s oldest frozen part by hand, as `maintain` does.
fn fold(g: &Group, f: &mut Folder<NoZones>, part: usize) -> Result<(), FoldError> {
    let w = g.nodes[0].work();
    let part = &w.frozen[part];
    let base = u128::from(part.index());
    g.run(f.fold(part, base, &[], 0, w.now))
}

/// A part the files hold is not written again, whether its folder knows that or finds out: its
/// manifest write may have landed and its answer been lost.
#[test]
fn a_part_folded_already_is_not_folded_again() {
    let g = Group::new(Settings::default());
    g.elect(0);
    let mut f = g.folder(0);
    for i in 0..2 {
        g.commit(0, &rows(i * 20, 20));
        g.freeze(0);
    }
    fold(&g, &mut f, 0).unwrap();
    let puts = g.served(Op::Put);
    fold(&g, &mut f, 0).unwrap();
    assert_eq!(g.served(Op::Put), puts);
    // The second part's manifest write takes effect, and no answer comes.
    g.nodes[0].gate.fail_at(1, 9, true);
    fold(&g, &mut f, 1).unwrap_err();
    g.nodes[0].gate.resume();
    fold(&g, &mut f, 1).unwrap();
    let m = f.manifest().unwrap();
    assert_eq!((m.set.ssts.len(), m.next_l0), (2, 2));
    assert_eq!(m.set.ssts.iter().map(|e| e.seq).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(g.objects().len(), 2);
}

/// The manifest keeps a fold only until an install record names it.
#[test]
fn an_installed_fold_leaves_the_manifest() {
    let g = Group::new(Settings::default());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    for i in 0..3 {
        g.commit(0, &rows(i * 20, 20));
        g.maintain(0, &mut f).unwrap();
        let m = f.manifest().unwrap();
        let folds: Vec<u64> = m.folds.iter().map(|f| f.freeze_index).collect();
        assert_eq!(folds, [m.freeze_index]);
        assert_eq!(m.next_l0, u64::from(i) + 1);
    }
}

/// A compaction that leaves L0 as large as it was is not repeated, and the next one that can
/// help is still run.
#[test]
fn a_compaction_that_cannot_help_is_run_once() {
    let mut settings = eager();
    settings.policy = Policy {
        l0_ratio_pct: 1_000,
        l0_files_max: 20,
        l0_merge_files: 1,
        l0_alike_pct: 300,
    };
    let g = Group::new(settings);
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    // The run, and one small file above it: alone, a merge only copies it.
    g.commit(0, &rows(0, 200));
    g.maintain(0, &mut f).unwrap();
    assert_eq!(l0_files(&f.manifest().unwrap().set), 0);
    for i in 0..3 {
        g.commit(0, &[(key(2, i), Some(vec![9]))]);
        g.maintain(0, &mut f).unwrap();
        assert_eq!(l0_files(&f.manifest().unwrap().set), 1, "commit {i}");
        let before = g.requests();
        g.maintain(0, &mut f).unwrap();
        assert_eq!(g.requests(), before);
    }
    g.assert_reads(0, g.now());
}

/// A compaction's record claims two outputs for each target's worth it reads, and two more.
#[test]
fn a_compaction_claims_room_for_cuts() {
    let mut settings = eager();
    settings.policy.l0_merge_files = 3;
    settings.policy.l0_ratio_pct = 1_000_000;
    let g = Group::new(settings.clone());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    for i in 0..2 {
        g.commit(0, &rows(i * 100, 100));
        g.maintain(0, &mut f).unwrap();
    }
    assert!(f.compaction(None, ts(0)).is_none());
    g.commit(0, &rows(200, 100));
    g.freeze(0);
    fold(&g, &mut f, 0).unwrap();
    let read: u64 = (f.manifest().unwrap().set.ssts.iter())
        .map(|e| e.meta.object_len)
        .sum();
    let target = settings.compact.target_bytes.max(read.div_ceil(1_024));
    let planned = f.compaction(None, ts(0)).expect("three files");
    assert!(read > 3 * target);
    assert_eq!(u64::from(planned.outputs), 2 * read.div_ceil(target) + 2);
}

/// Another range dropped at the same time is another drop.
#[test]
fn two_ranges_dropped_at_one_time_are_both_hidden() {
    let g = Group::new(eager());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 60));
    g.maintain(0, &mut f).unwrap();
    let at = g.now() + 1;
    for db in [2u64, 3] {
        let range = KeyRange::new(&db.to_be_bytes(), &(db + 1).to_be_bytes());
        g.run(f.drop_range(&range, ts(at), ts(0))).unwrap();
    }
    assert_eq!(f.manifest().unwrap().set.drops.len(), 2);
}

/// A sweep that has done all it may says so: at its bound exactly nothing is left to come for.
#[test]
fn a_sweep_of_its_bound_exactly_is_the_last() {
    for (listed, again) in [(1_024, false), (1_025, true)] {
        let g = Group::new(Settings::default());
        g.elect(0);
        let retired = (0..listed).map(|id| Retired { id, at: 0 }).collect();
        g.write(
            0,
            Manifest {
                bucket: BUCKET,
                retired,
                ..Manifest::default()
            },
        );
        g.advance(2 * HOUR);
        let mut f = g.folder(0);
        assert_eq!(g.maintain(0, &mut f).unwrap().is_some(), again);
        assert_eq!(g.served(Op::Delete), 1_024);
    }
}

/// Nothing is asked of the store once the tenure is over, whoever still holds its folder.
#[test]
fn a_folder_of_a_tenure_that_is_over_does_nothing() {
    let g = Group::new(eager());
    g.elect(0);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 20));
    g.freeze(0);
    fold(&g, &mut f, 0).unwrap();
    g.commit(0, &rows(20, 20));
    g.freeze(0);
    assert!(!f.tenure().is_over());
    f.tenure().end();
    assert!(f.tenure().is_over());
    let before = g.requests();
    let r = fold(&g, &mut f, 1);
    assert!(matches!(r, Err(FoldError::Over)), "{r:?}");
    let all = KeyRange::all();
    let r = g.run(f.drop_range(&all, ts(99), ts(0)));
    assert!(matches!(r, Err(FoldError::Over)), "{r:?}");
    assert_eq!(g.requests(), before);
}

/// A compaction that failed is tried again when the folder said, not before; one that did its
/// work and whose answer was lost is not, so only the deletes are left to come back for.
#[test]
fn a_failed_compaction_is_tried_again_in_time_unless_it_is_done() {
    let (mut failed, mut done) = (0, 0);
    for n in 2.. {
        let g = Group::new(eager());
        g.elect(0);
        g.due(0, true);
        let mut f = g.folder(0);
        g.commit(0, &rows(0, 20));
        g.maintain(0, &mut f).unwrap();
        g.commit(0, &rows(20, 20));
        g.nodes[0].gate.fail_at(n, 9, true);
        let at = g.nodes[0].work().now;
        let first = g.maintain(0, &mut f);
        let reached = g.nodes[0].gate.reached();
        g.nodes[0].gate.resume();
        if !reached {
            break;
        }
        first.unwrap_err();
        let next = g.maintain(0, &mut f).unwrap().expect("not at rest");
        if l0_files(&f.manifest().unwrap().set) == 0 {
            assert!(next >= later(at, HOUR), "{n}: only deletes are left");
            done += 1;
            continue;
        }
        let now = g.nodes[0].work().now;
        assert!(
            at < next && next <= later(now, Duration::from_secs(10)),
            "{n}"
        );
        let wait = Duration::from_micros(next.micros() - now.micros());
        g.advance(wait - Duration::from_micros(1));
        let before = g.requests();
        assert_eq!(g.maintain(0, &mut f).unwrap(), Some(next), "{n}: too early");
        assert_eq!(g.requests(), before);
        g.advance(Duration::from_micros(1));
        g.maintain(0, &mut f).unwrap();
        assert_eq!(l0_files(&f.manifest().unwrap().set), 0, "{n}: tried again");
        failed += 1;
    }
    assert!(failed > 0 && done > 0, "{failed} and {done}");
}

/// The group is told of each fold once, of a compaction without one, and of nothing at rest.
#[test]
fn the_group_is_told_everything_once() {
    let g = Group::new(eager());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    for i in 0..2 {
        g.commit(0, &rows(i * 20, 20));
        g.maintain(0, &mut f).unwrap();
    }
    let told = |g: &Group| -> Vec<usize> { g.installs().iter().map(|i| i.folds.len()).collect() };
    assert_eq!(told(&g), [1, 1, 0]);
    g.maintain(0, &mut f).unwrap();
    assert_eq!(told(&g).len(), 3);
}

/// A freeze is settled once its part is in the files: whatever still pins the part in memory, and
/// whether or not the next one can be folded.
#[test]
fn a_freeze_is_settled_with_its_own_fold() {
    let g = Group::new(Settings::default());
    g.elect(0);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 20));
    g.nodes[0].hold(1);
    g.freeze(0);
    g.maintain(0, &mut f).unwrap();
    assert_eq!(g.nodes[0].frozen(), 1, "pinned");
    assert_eq!(g.nodes[0].ledger().claims().count(), 0);
    g.nodes[0].release();
    for i in 1..3 {
        g.commit(0, &rows(i * 20, 20));
        g.freeze(0);
    }
    // The first of the two is folded; every request after that fails, but for the settling.
    g.nodes[0].gate.fail_at(2, 1_000, false);
    g.maintain(0, &mut f).unwrap_err();
    g.nodes[0].gate.fail_at(1, 1_000, false);
    g.maintain(0, &mut f).unwrap_err();
    assert_eq!(g.nodes[0].ledger().claims().count(), 1);
}

//! Folds that bring seals for search indexes, and the indexes' own work between them (AC-53 to
//! AC-55). `tests/faults.rs` stops the leader at each request of the same.

mod group;

use group::stand::{Bad, Broken};
use group::{Group, HOUR, Job, Ran, key, rows};
use std::sync::atomic::Ordering;
use std::time::Duration;

use pscale_blob::Op;
use pscale_clock::Timestamp;
use pscale_fold::{Settings, maintain};

fn led(want: &[u64]) -> Group {
    // When the folder wants to be asked again is not for dead rows here.
    let mut settings = Settings::default();
    settings.dead.within = Duration::MAX;
    settings.dead.prices.gb_day = 0;
    let g = Group::new(settings);
    g.elect(0);
    g.due(0, true);
    g.want(want);
    g
}

const OPS: [Op; 5] = [Op::Get, Op::Head, Op::Put, Op::Delete, Op::List];

/// What the store served by the kind of request.
fn served(g: &Group) -> [u64; 5] {
    OPS.map(|op| g.served(op))
}

/// AC-53: a pack for all indexes, and nothing if none has anything in the part.
#[test]
fn a_fold_with_seals_makes_one_put_more() {
    let folds = |want: &[u64], dbs: &[u64]| {
        let g = led(want);
        let mut f = g.folder(0);
        g.commit(0, &rows(0, 60));
        g.maintain(0, &mut f).unwrap();
        g.maintain(0, &mut f).unwrap();
        assert_eq!(g.usable(f.manifest().unwrap()), want);
        g.wishes().idle = true;
        let before = served(&g);
        let some = dbs.iter().map(|&db| (key(db, 1), Some(vec![1; 9])));
        g.commit(0, &some.collect::<Vec<_>>());
        g.maintain(0, &mut f).unwrap();
        let after = served(&g);
        assert_eq!(g.maintain(0, &mut f).unwrap().is_some(), !want.is_empty());
        assert_eq!(served(&g), after, "an idle bucket makes no request");
        g.assert_whole(&f);
        g.advance(2 * HOUR);
        g.maintain(0, &mut f).unwrap();
        let deletes = g.served(Op::Delete) - after[3];
        g.assert_no_more(&f, "after a while");
        ([0, 1, 2, 3, 4].map(|i| after[i] - before[i]), deletes)
    };
    // The file and the manifest.
    let plain = [0, 0, 2, 0, 0];
    let with_pack = [0, 0, 3, 0, 0];
    assert_eq!(folds(&[], &[2, 3, 4]), (plain, 0));
    assert_eq!(folds(&[2], &[2]).0, with_pack);
    assert_eq!(folds(&[2, 3, 4], &[2, 3, 4]).0, with_pack);
    assert_eq!(folds(&[2, 3], &[4]).0, plain, "nothing for an index");
}

/// AC-55: the rows are folded as without the index, which is built again by itself.
#[test]
fn a_seal_that_goes_wrong_holds_no_fold_up() {
    let run = |broken: Option<Broken>| {
        let g = led(&[2, 3]);
        let mut f = g.folder(0);
        g.commit(0, &rows(0, 60));
        g.maintain(0, &mut f).unwrap();
        {
            let mut w = g.wishes();
            (w.broken, w.idle) = (broken, true);
        }
        g.commit(0, &rows(60, 60));
        let puts = g.served(Op::Put);
        g.maintain(0, &mut f).unwrap();
        let more = g.served(Op::Put) - puts;
        let packs = matches!(broken, None | Some(Broken::Long));
        assert_eq!(more, if packs { 3 } else { 2 }, "{broken:?}");
        let m = f.manifest().unwrap().clone();
        assert_eq!(g.usable(&m).len(), if broken.is_some() { 0 } else { 2 });
        {
            let mut w = g.wishes();
            (w.broken, w.idle) = (None, false);
        }
        g.maintain(0, &mut f).unwrap();
        assert_eq!(g.usable(f.manifest().unwrap()), [2, 3], "{broken:?}");
        for _ in 0..2 {
            g.assert_whole(&f);
            g.assert_reads(0, g.now());
            g.advance(2 * HOUR);
            g.maintain(0, &mut f).unwrap();
        }
        g.assert_no_more(&f, &format!("{broken:?}"));
        (m.set.ssts[1].clone(), m.folds.clone(), m.freeze_index)
    };
    let fine = run(None);
    for broken in [Broken::Says, Broken::Panics, Broken::Lies, Broken::Long] {
        assert_eq!(run(Some(broken)), fine, "{broken:?}");
    }
}

/// AC-55: a store that takes files and no packs does not hold up the folds for long.
#[test]
fn a_pack_that_is_never_taken_is_given_up() {
    let g = led(&[2]);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 60));
    g.maintain(0, &mut f).unwrap();
    let refuse = |to| g.nodes[0].gate.no_packs.store(to, Ordering::Relaxed);
    refuse(true);
    g.commit(0, &rows(60, 60));
    let index = f.freeze_index();
    let mut tries = 0;
    while f.freeze_index() == index {
        g.maintain(0, &mut f).unwrap_err();
        tries += 1;
    }
    assert_eq!(tries, 3);
    // The rebuild failed too, and holds nothing up: folds go on, and it waits longer each time.
    let mut failed = 0;
    for i in 0..40 {
        g.commit(0, &rows(120 + i, 2));
        g.advance(Duration::from_secs(10));
        match g.maintain(0, &mut f) {
            Ok(next) => assert!(next.is_some()),
            Err(_) => failed += 1,
        }
        assert_eq!(g.nodes[0].frozen(), 0);
    }
    assert!((3..=6).contains(&failed), "{failed} tries");
    g.assert_whole(&f);
    g.assert_reads(0, g.now());
    assert!(g.usable(f.manifest().unwrap()).is_empty());
    refuse(false);
    g.advance(2 * HOUR);
    for _ in 0..2 {
        g.maintain(0, &mut f).unwrap();
        g.advance(2 * HOUR);
    }
    g.assert_whole(&f);
    assert_eq!(g.usable(f.manifest().unwrap()), [2]);
    g.assert_no_more(&f, "after a while");
    // One that went through forgets the ones refused before it.
    g.commit(0, &rows(190, 9));
    g.maintain(0, &mut f).unwrap();
    for i in 0..2 {
        refuse(true);
        g.commit(0, &rows(200 + 9 * i, 9));
        g.maintain(0, &mut f).unwrap_err();
        g.maintain(0, &mut f).unwrap_err();
        refuse(false);
        g.maintain(0, &mut f).unwrap();
        assert_eq!(g.usable(f.manifest().unwrap()), [2]);
    }
}

/// A pack that a view held on this node names is not deleted, however old.
#[test]
fn a_view_keeps_its_packs() {
    let g = led(&[2]);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 60));
    g.maintain(0, &mut f).unwrap();
    let view = f.view().unwrap().clone();
    let packs = view.manifest().search.as_ref().unwrap().packs.clone();
    assert!(!packs.is_empty());
    g.want(&[]);
    for _ in 0..3 {
        g.maintain(0, &mut f).unwrap();
        g.advance(2 * HOUR);
    }
    g.assert_indexes(view.manifest());
    drop(view);
    for _ in 0..2 {
        g.maintain(0, &mut f).unwrap();
        g.advance(2 * HOUR);
    }
    assert_eq!(g.packs(), 0);
    g.commit(0, &rows(60, 60));
    g.maintain(0, &mut f).unwrap();
    let search = f.manifest().unwrap().search.clone().unwrap();
    assert!(search.retired.len() <= 1, "what is deleted leaves the list");
}

/// The log has a build's snapshot before the manifest does: whoever leads next commits above it.
#[test]
fn a_snapshot_is_in_the_log_before_a_manifest_names_it() {
    let g = led(&[]);
    g.due(0, false);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 60));
    g.maintain(0, &mut f).unwrap();
    g.want(&[2]);
    assert!(g.installs().is_empty());
    g.nodes[0].gate.stop_at(0, false);
    let mut job: Job<'_> = Box::pin(maintain(&g.nodes[0], &mut f));
    assert!(matches!(g.until_stopped(0, &mut job), Ran::Stopped));
    let manifest = pscale_bucket::store::manifest_key(group::BUCKET);
    assert!(g.store.peek(&manifest).is_none());
    let floors: Vec<u64> = g.installs().iter().map(|i| i.floor.as_u64()).collect();
    assert_eq!(floors, [g.now()]);
    g.nodes[0].gate.resume();
    g.run(&mut job).unwrap();
    drop(job);
    // That was one piece of the build.
    g.maintain(0, &mut f).unwrap();
    g.assert_whole(&f);
    assert_eq!(g.usable(f.manifest().unwrap()), [2]);
}

/// Work that fails is tried ever later, leaves nothing behind, and holds up neither folds nor
/// compactions nor deletes.
#[test]
fn failing_work_on_indexes_is_no_ones_trouble() {
    use Bad::*;
    for bad in [PanicsFirst, Panics, Fails, Misnames, TooMany, Idles] {
        let g = Group::new(group::eager());
        g.elect(0);
        g.due(0, true);
        g.want(&[2, 3]);
        let mut f = g.folder(0);
        g.commit(0, &rows(0, 60));
        g.maintain(0, &mut f).unwrap();
        g.wishes().bad = Some(bad);
        let logged = g.nodes[0].ledger().claims().count();
        for i in 0..20 {
            g.commit(0, &rows(60 + i, 6));
            let next = g.maintain(0, &mut f).unwrap();
            assert!(next.is_some(), "{bad:?}: it says when to come back");
            assert_eq!(g.nodes[0].frozen(), 0);
            assert!(g.nodes[0].ledger().claims().count() <= logged + 1);
            g.advance(Duration::from_secs(20));
        }
        let made = g.wishes().made();
        assert!((3..60).contains(&made), "{bad:?}: {made} tries");
        g.wishes().bad = None;
        for _ in 0..3 {
            g.advance(2 * HOUR);
            g.maintain(0, &mut f).unwrap();
        }
        g.assert_whole(&f);
        g.assert_reads(0, g.now());
        assert_eq!(g.usable(f.manifest().unwrap()), [2, 3], "{bad:?}");
        g.assert_no_more(&f, &format!("{bad:?}"));
    }
}

/// The host is told when the indexes want to be asked again.
#[test]
fn an_index_says_when_it_has_work() {
    let g = led(&[]);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 60));
    assert_eq!(g.maintain(0, &mut f).unwrap(), None);
    let soon = Some(Timestamp::from_u64(1 << 40));
    g.wishes().next = soon;
    assert_eq!(g.maintain(0, &mut f).unwrap(), soon);
    // One that panics has nothing to say.
    let bad = |bad| {
        let mut w = g.wishes();
        (w.bad, w.idle) = (Some(bad), bad == Bad::PanicsFirst);
    };
    bad(Bad::PanicsFirst);
    assert_eq!(g.maintain(0, &mut f).unwrap(), None);
    // After work that failed, the folder says when.
    bad(Bad::Fails);
    g.wishes().next = None;
    assert!(g.maintain(0, &mut f).unwrap().is_some());
}

/// While a bucket has no set, no claim would cover a pack: none is written.
#[test]
fn the_first_work_on_indexes_writes_no_pack() {
    let g = led(&[]);
    g.wishes().bad = Some(Bad::Idles);
    let mut f = g.folder(0);
    // Not folded yet, so there is no manifest and no set.
    g.maintain(0, &mut f).unwrap();
    assert!(g.wishes().made() > 0);
    assert_eq!((g.packs(), g.nodes[0].ledger().claims().count()), (0, 0));
}

//! The folder over a group's log (AC-128, AC-130 to AC-132).

mod group;

use group::{Group, HOUR, Job, Ran, Rows, eager, key, rows, ts};
use pscale_blob::Op;
use pscale_bucket::manifest::{MAX_FOLDS, MAX_RETIRED};
use pscale_bucket::{Manifest, Retired};
use pscale_fold::compact::{Policy, l0_files};
use pscale_fold::{Folder, Host, Settings, maintain};
use pscale_sst::KeyRange;
use pscale_sst::zone::NoZones;
use std::time::Duration;

/// AC-128: a fold is one PUT of its file and one manifest write; a quiet bucket asks for nothing.
#[test]
fn a_flush_is_two_puts_and_a_quiet_bucket_is_free() {
    let g = Group::new(Settings::default());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 30));
    g.maintain(0, &mut f).unwrap();
    // The first look at the bucket reads its manifest.
    assert_eq!((g.served(Op::Get), g.served(Op::Put)), (1, 2));
    g.commit(0, &rows(30, 30));
    g.maintain(0, &mut f).unwrap();
    assert_eq!((g.served(Op::Get), g.served(Op::Put)), (1, 4));
    assert_eq!(g.requests(), 5, "no LIST, HEAD or DELETE");
    assert_eq!(g.nodes[0].frozen(), 0);
    for _ in 0..5 {
        g.advance(HOUR);
        g.maintain(0, &mut f).unwrap();
    }
    assert_eq!(g.requests(), 5);
    assert_eq!(g.nodes[0].ledger().holds(), None);
    (0..=g.now()).for_each(|s| g.assert_reads(0, s));
}

/// AC-130: each follower that still holds a fold's rows builds the same content, also when a
/// leader of another term installed it.
#[test]
fn followers_rebuild_what_an_install_record_names() {
    let g = Group::new(eager());
    g.elect(0);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 50));
    g.due(0, true);
    g.nodes[0].gate.stop_at(3, false);
    // Stopped once the manifest names the fold, before the group hears of it.
    let mut job: Job<'_> = Box::pin(maintain(&g.nodes[0], &mut f));
    let ran = g.until_stopped(0, &mut job);
    assert!(matches!(ran, Ran::Done(Ok(_))), "three requests: a fold");
    drop(job);
    g.nodes[1].catch_up();
    assert_eq!(g.nodes[1].rebuilt(), 1);
    g.commit(0, &rows(50, 50));
    // The second fold's manifest write lands, and its leader dies at once.
    g.nodes[0].gate.stop_at(1, true);
    let mut job: Job<'_> = Box::pin(maintain(&g.nodes[0], &mut f));
    assert!(matches!(g.until_stopped(0, &mut job), Ran::Stopped));
    drop(job);
    g.elect(1);
    let mut f = g.folder(1);
    let puts = g.served(Op::Put);
    g.maintain(1, &mut f).unwrap();
    assert!(g.served(Op::Put) > puts);
    g.nodes[2].catch_up();
    assert_eq!(g.nodes[2].rebuilt(), 2, "both terms' folds");
    g.assert_reads(1, g.now());
}

/// AC-131: at 20 L0 files they go into the run, at a horizon no open snapshot is below.
#[test]
fn twenty_l0_files_go_into_the_run_at_the_oldest_snapshot() {
    let never = Policy {
        l0_ratio_pct: u64::MAX / (1 << 40),
        l0_files_max: 20,
        l0_merge_files: usize::MAX,
        l0_alike_pct: 300,
    };
    let g = Group::new(Settings {
        policy: never,
        ..eager()
    });
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    let l0 = |f: &Folder<NoZones>| {
        let m = f.manifest().unwrap().clone();
        m.set.ssts.iter().filter(|e| e.level == 0).count()
    };
    let mut snapshot = 0;
    for i in 0..45u32 {
        g.commit(0, &rows(i * 7, 7));
        if i == 10 {
            snapshot = g.now();
            g.nodes[0].hold(snapshot);
        }
        g.maintain(0, &mut f).unwrap();
        let want = (i as usize + 1) % 20;
        assert_eq!(l0(&f), want, "after {} folds", i + 1);
        let horizon = f.manifest().unwrap().gc_horizon;
        assert_eq!(horizon, if i < 19 { 0 } else { snapshot });
        g.assert_reads(0, snapshot);
        g.assert_reads(0, g.now());
    }
    g.nodes[0].release();
    let end = g.now();
    for i in 45..60 {
        g.commit(0, &rows(i * 7, 7));
        g.maintain(0, &mut f).unwrap();
    }
    let horizon = f.manifest().unwrap().gc_horizon;
    assert_eq!(horizon, g.now(), "nothing open: up to the newest fold");
    assert!(horizon > end);
    g.assert_reads(0, g.now());
}

/// A leader deletes no object a view of its own still names, however old, and deletes it once
/// when the view is gone.
#[test]
fn a_held_view_keeps_its_objects() {
    let g = Group::new(eager());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 40));
    g.maintain(0, &mut f).unwrap();
    let held = g.nodes[0].view().unwrap();
    for i in 1..4 {
        g.commit(0, &rows(i * 40, 40));
        g.maintain(0, &mut f).unwrap();
        g.advance(2 * HOUR);
    }
    g.maintain(0, &mut f).unwrap();
    let id = held.manifest().set.ssts[0].id;
    let there = |g: &Group| {
        let key = pscale_bucket::store::sst_key(group::BUCKET, id);
        g.store.peek(&key).is_some()
    };
    assert!(f.manifest().unwrap().retired.iter().any(|r| r.id == id));
    assert!(there(&g));
    let next = g.maintain(0, &mut f).unwrap().expect("it is due and held");
    let now = g.nodes[0].work().now.micros();
    assert!((now..=now + 60_000_000).contains(&next.micros()));
    drop(held);
    let before = g.served(Op::Delete);
    g.maintain(0, &mut f).unwrap();
    assert!(!there(&g));
    assert_eq!(g.served(Op::Delete), before + 1);
    g.maintain(0, &mut f).unwrap();
    assert_eq!(g.served(Op::Delete), before + 1, "once");
    g.commit(0, &rows(200, 10));
    g.maintain(0, &mut f).unwrap();
    assert!(!f.manifest().unwrap().retired.iter().any(|r| r.id == id));
}

/// More folds than one install record carries go in several.
#[test]
fn a_backlog_of_folds_is_reported_in_pieces() {
    let g = Group::new(Settings::default());
    g.elect(0);
    let mut f = g.folder(0);
    let n = MAX_FOLDS as u32 + 5;
    for i in 0..n {
        g.commit(0, &rows(i, 1));
        g.freeze(0);
    }
    assert_eq!(g.nodes[0].frozen(), n as usize);
    g.maintain(0, &mut f).unwrap();
    assert_eq!(g.nodes[0].frozen(), 0);
    g.nodes[1].catch_up();
    assert_eq!(g.nodes[1].rebuilt(), n as usize);
    assert_eq!(g.nodes[1].ledger().holds(), None);
    g.assert_reads(0, g.now());
}

/// Merges L0 into many files over a large run of `dbs` databases, then leaves the bucket alone.
/// Returns the sorted files left in L0.
fn merge_into_many(dbs: u32) -> usize {
    let g = Group::new(Settings {
        policy: Policy {
            l0_ratio_pct: 10,
            l0_files_max: 20,
            l0_merge_files: 3,
            l0_alike_pct: 300,
        },
        ..eager()
    });
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    // A run of ten times what follows, then L0 files of many outputs' bytes each.
    let table = |from: u32, n: u32| -> Rows {
        let value = |i: u32| (0..64).map(|b| (i * 31 + b * i) as u8).collect();
        let row = |i| (key(u64::from(2 + i % dbs), i), Some(value(i)));
        (from..from + n).map(row).collect()
    };
    for i in 0..3 {
        g.commit(0, &table(i * 1_500, 1_500));
        g.maintain(0, &mut f).unwrap();
    }
    let levels = |f: &Folder<NoZones>| {
        let set = f.manifest().unwrap().set.clone();
        let l0 = set.ssts.iter().filter(|e| e.level == 0).count();
        (l0, l0_files(&set), set.ssts.len() - l0)
    };
    let (l0, _, run) = levels(&f);
    assert!(l0 == 0 && run > 20, "{l0} and {run}");
    for i in 0..3 {
        g.commit(0, &table(i * 60, 60));
        g.maintain(0, &mut f).unwrap();
    }
    let (l0, files, still) = levels(&f);
    assert!(l0 >= 3 && still == run, "{l0} {still}");
    let before = g.requests();
    for _ in 0..3 {
        g.maintain(0, &mut f).unwrap();
    }
    assert_eq!(g.requests(), before);
    g.assert_reads(0, g.now());
    files
}

/// AC-128, AC-131: L0 merged into more files than would ask for a merge is one sorted file, and
/// a quiet bucket stays free. So it does where the files cannot be told apart: an SST too small to
/// name its bounds counts as covering its whole database.
#[test]
fn a_merge_into_many_files_counts_as_one_and_is_not_repeated() {
    assert_eq!(merge_into_many(30), 1);
    assert!(merge_into_many(1) >= 3);
}

/// A compaction's record never claims more outputs than a record may, however small its files.
#[test]
fn a_compaction_of_tiny_files_claims_a_bounded_number() {
    let mut settings = eager();
    (settings.compact.target_bytes, settings.compact.max_bytes) = (1, 1);
    let g = Group::new(settings);
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    for i in 0..2 {
        g.commit(0, &rows(i * 100, 100));
        g.maintain(0, &mut f).unwrap();
    }
    let set = &f.manifest().unwrap().set;
    assert!(set.ssts.len() > 20 && set.ssts.iter().all(|e| e.level == 1));
    g.assert_reads(0, g.now());
}

/// Very many deletes are spread over sweeps.
#[test]
fn a_sweep_deletes_a_bounded_number() {
    let g = Group::new(Settings::default());
    g.elect(0);
    let retired = (0..1_500).map(|id| Retired { id, at: 0 }).collect();
    let bucket = group::BUCKET;
    let manifest = Manifest {
        bucket,
        retired,
        ..Manifest::default()
    };
    g.write(0, manifest);
    g.advance(2 * HOUR);
    let mut f = g.folder(0);
    assert!(g.maintain(0, &mut f).unwrap().is_some());
    assert_eq!(g.served(Op::Delete), 1_024);
    assert_eq!(g.maintain(0, &mut f).unwrap(), None);
    assert_eq!(g.served(Op::Delete), 1_500);
}

/// No compaction adds to a list of deletions that is far behind.
#[test]
fn compaction_waits_for_deletes() {
    for (listed, waits) in [(MAX_RETIRED / 2, false), (MAX_RETIRED / 2 + 1, true)] {
        let g = Group::new(eager());
        g.elect(0);
        let manifest = Manifest {
            bucket: group::BUCKET,
            next_l0: 1,
            retired: (0..listed as u128)
                .map(|id| Retired { id, at: 0 })
                .collect(),
            ..Manifest::default()
        };
        g.write(0, manifest);
        g.due(0, true);
        let mut f = g.folder(0);
        g.commit(0, &rows(0, 20));
        g.maintain(0, &mut f).unwrap();
        g.commit(0, &rows(20, 20));
        g.maintain(0, &mut f).unwrap();
        let l0 = l0_files(&f.manifest().unwrap().set);
        assert_eq!(l0, if waits { 2 } else { 0 });
    }
}

/// Objects wait `retire_after` before they go.
#[test]
fn a_retired_object_waits_its_time() {
    let g = Group::new(eager());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    for i in 0..2 {
        g.commit(0, &rows(i * 40, 40));
        g.maintain(0, &mut f).unwrap();
    }
    assert!(!f.manifest().unwrap().retired.is_empty());
    g.advance(HOUR - Duration::from_secs(5));
    g.maintain(0, &mut f).unwrap();
    assert_eq!(g.served(Op::Delete), 0);
    g.advance(Duration::from_secs(5));
    g.maintain(0, &mut f).unwrap();
    let n = f.manifest().unwrap().retired.len() as u64;
    assert_eq!(g.served(Op::Delete), n);
}

#[test]
fn a_dropped_table_is_hidden_and_its_rows_go() {
    let g = Group::new(eager());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    g.commit(0, &rows(0, 60));
    g.maintain(0, &mut f).unwrap();
    let db = KeyRange::new(&3u64.to_be_bytes(), &4u64.to_be_bytes());
    let at = g.now() + 1;
    let puts = g.served(Op::Put);
    g.run(f.drop_range(&db, ts(at), ts(0))).unwrap();
    g.run(f.drop_range(&db, ts(at), ts(0))).unwrap();
    assert_eq!(
        g.served(Op::Put),
        puts + 1,
        "a repeated drop writes nothing"
    );
    assert_eq!(f.manifest().unwrap().gc_horizon, at);
    let view = f.view().unwrap().clone();
    let get = |db, k| g.run(view.get(&key(db, k), ts(at))).unwrap();
    assert!((0..40).all(|k| get(3, k).is_none()));
    assert!((0..40).any(|k| get(2, k).is_some()));
    let dbs = |f: &Folder<NoZones>| {
        let m = f.manifest().unwrap().clone();
        let ids = m.set.ssts.iter().flat_map(|e| &e.meta.dbs);
        ids.map(|d| d.db_id).collect::<Vec<_>>()
    };
    assert!(dbs(&f).contains(&3));
    g.commit(0, &[(key(2, 1), None)]);
    g.maintain(0, &mut f).unwrap();
    assert!(!dbs(&f).contains(&3), "a compaction leaves them out");
}

//! AC-471 to AC-474: a folder drops dead rows though nobody writes to the bucket any more.

mod group;

use group::{Group, HOUR, Rows, key};
use pscale_blob::Op;
use pscale_clock::Timestamp;
use pscale_fold::compact::Policy;
use pscale_fold::{Folder, Host, Settings};
use pscale_sst::zone::NoZones;

/// Bytes of rows in the files the manifest names.
fn stored(f: &Folder<NoZones>) -> u64 {
    let m = f.manifest().unwrap();
    m.set.ssts.iter().map(|e| e.meta.data_bytes).sum()
}

/// `n` rows of a kilobyte that no codec makes smaller.
fn wide(n: u32) -> Rows {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut byte = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u8
    };
    let mut row = |i| (key(2, i), Some((0..1000).map(|_| byte()).collect()));
    (0..n).map(&mut row).collect()
}

/// Maintains the bucket when it asked to be, `next` and then each time only, for `days`. Returns the
/// hours at which it made a request.
fn idle(g: &Group, f: &mut Folder<NoZones>, next: &mut Option<Timestamp>, days: u32) -> Vec<u32> {
    let mut busy = Vec::new();
    let mut before = g.requests();
    for hour in 1..=24 * days {
        g.advance(HOUR);
        if next.is_some_and(|t| t <= g.nodes[0].work().now) {
            *next = g.maintain(0, f).unwrap();
        }
        if g.requests() > before {
            busy.push(hour);
        }
        before = g.requests();
    }
    busy
}

/// What the default for dead rows is, in hours.
const LIMIT: u32 = 6 * 24;

/// Folds `wide(1_000)` and then the deletes of all but the first hundred.
fn mostly_deleted(g: &Group, f: &mut Folder<NoZones>) -> Option<Timestamp> {
    g.commit(0, &wide(1_000));
    g.maintain(0, f).unwrap();
    let gone: Rows = (100..1_000).map(|i| (key(2, i), None)).collect();
    g.commit(0, &gone);
    g.maintain(0, f).unwrap()
}

/// AC-471: rows deleted in a bucket that nobody writes to any more leave the store within the week, by
/// one merge. No request is made before it and none after its inputs are deleted.
#[test]
fn deleted_rows_go_though_nothing_else_is_written() {
    let g = Group::new(Settings::default());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    let mut next = mostly_deleted(&g, &mut f);
    let before = stored(&f);
    assert!(before > 1_000_000);
    let (gets, puts) = (g.served(Op::Get), g.served(Op::Put));
    let busy = idle(&g, &mut f, &mut next, 30);
    assert!(stored(&f) < before / 8, "{} of {before}", stored(&f));
    assert_eq!(busy, [LIMIT, LIMIT + 1], "the merge, then its inputs go");
    let (gets, puts) = (g.served(Op::Get) - gets, g.served(Op::Put) - puts);
    assert!(gets <= 6, "{gets} GETs of a megabyte in two files");
    assert_eq!(puts, 2, "one file and the manifest");
    assert_eq!(g.objects().len(), 1);
    g.assert_reads(0, g.now());
}

/// AC-471: rows of the run that are written anew in every fold, smaller, go in time too: merges of the new
/// files among themselves don't make them look young.
#[test]
fn rows_written_again_and_again_do_not_keep_the_old_ones() {
    let g = Group::new(Settings::default());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    g.on_time();
    g.commit(0, &wide(1_000));
    g.maintain(0, &mut f).unwrap();
    // Into the run, with one more database.
    for i in 1..Policy::default().l0_merge_files as u32 {
        g.commit(0, &[(key(3, i), Some(vec![1]))]);
        g.maintain(0, &mut f).unwrap();
    }
    assert!(f.manifest().unwrap().set.ssts.iter().all(|e| e.level == 1));
    for hour in 0..=LIMIT {
        assert!(stored(&f) > 1_000_000, "in hour {hour}");
        g.advance(HOUR);
        g.on_time();
        let again: Rows = (0..900)
            .map(|i| (key(2, i), Some(vec![hour as u8])))
            .collect();
        g.commit(0, &again);
        g.maintain(0, &mut f).unwrap();
    }
    assert!(stored(&f) < 200_000, "{} left", stored(&f));
    g.assert_reads(0, g.now());
}

/// AC-472: rows that a snapshot still needs stay, whatever their age, and the wait costs no request. They
/// go within minutes once it has ended, also when a merge took them into the run meanwhile.
#[test]
fn rows_held_by_a_snapshot_go_when_it_ends() {
    for merged in [false, true] {
        let g = Group::new(Settings::default());
        g.elect(0);
        g.due(0, true);
        let mut f = g.folder(0);
        g.commit(0, &wide(1_000));
        g.maintain(0, &mut f).unwrap();
        let open = g.now();
        g.nodes[0].hold(open);
        let gone: Rows = (0..1_000).map(|i| (key(2, i), None)).collect();
        g.commit(0, &gone);
        let mut next = g.maintain(0, &mut f).unwrap();
        if merged {
            for i in 2..Policy::default().l0_merge_files as u32 {
                g.commit(0, &[(key(3, i), Some(vec![7]))]);
                next = g.maintain(0, &mut f).unwrap();
            }
            let m = f.manifest().unwrap();
            assert!(m.set.ssts.iter().all(|e| e.level == 1), "in the run");
        }
        let before = stored(&f);
        assert!(before > 1_000_000);
        let requests = |hours: &[u32]| hours.iter().filter(|&&h| h > 2).count();
        assert_eq!(
            requests(&idle(&g, &mut f, &mut next, 20)),
            0,
            "nothing to gain"
        );
        assert_eq!(stored(&f), before);
        g.assert_reads(0, open);
        g.nodes[0].release();
        assert_eq!(idle(&g, &mut f, &mut next, 20), [1, 2]);
        assert!(stored(&f) < 1_000, "{} left", stored(&f));
        g.assert_reads(0, g.now());
    }
}

/// AC-473: a new leader that has read the manifest comes to the same time as the one before.
#[test]
fn a_new_leader_drops_them_at_the_same_time() {
    let g = Group::new(Settings::default());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    mostly_deleted(&g, &mut f);
    let at = f.next_dead(None, g.nodes[0].work().now).unwrap();
    g.advance(24 * HOUR);
    drop(f);
    g.elect(1);
    let mut f = g.folder(1);
    assert_eq!(g.maintain(1, &mut f).unwrap(), Some(at));
}

/// AC-474: the dead rows of a database whose key is revoked stay, and start no merge again and again.
#[test]
fn rows_of_a_revoked_database_start_one_merge_at_most() {
    let g = Group::new(Settings::default());
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    let mut next = mostly_deleted(&g, &mut f);
    g.keys.revoke(2);
    let puts = g.served(Op::Put);
    assert_eq!(f.new_files(), 2);
    let busy = idle(&g, &mut f, &mut next, 60);
    assert!(busy.len() <= 2, "busy at {busy:?}");
    // Nor do its files count as work that is late (AC-486).
    assert_eq!(f.new_files(), 0);
    assert!(g.served(Op::Put) <= puts + 2);
}

/// AC-474: neither merges of others' new files nor a new leader make the bucket start again on the dead rows
/// of a revoked database that lie in its run. Once the key is back and the bucket in use, they go.
#[test]
fn a_revoked_database_in_the_run_starts_no_merge_after_the_first() {
    let g = Group::new(Settings {
        policy: Policy {
            l0_ratio_pct: 1 << 40,
            ..Policy::default()
        },
        ..Settings::default()
    });
    g.elect(0);
    g.due(0, true);
    g.due(1, true);
    let mut f = g.folder(0);
    g.commit(0, &wide(1_000));
    g.commit(0, &[(key(3, 0), Some(vec![1]))]);
    g.maintain(0, &mut f).unwrap();
    g.nodes[0].hold(g.now());
    let gone: Rows = (0..1_000).map(|i| (key(2, i), None)).collect();
    g.commit(0, &gone);
    // Five files make the run, with what the snapshot holds.
    for i in 2..5 {
        g.maintain(0, &mut f).unwrap();
        g.commit(0, &[(key(3, i), Some(vec![2]))]);
    }
    g.maintain(0, &mut f).unwrap();
    let run = |f: &Folder<NoZones>| -> Vec<u128> {
        let m = f.manifest().unwrap();
        let run = m.set.ssts.iter().filter(|e| e.level > 0);
        run.map(|e| e.id).collect()
    };
    assert!(!run(&f).is_empty());
    g.nodes[0].release();
    g.nodes[1].catch_up();
    g.keys.revoke(2);
    g.advance(24 * LIMIT * HOUR);
    g.maintain(0, &mut f).unwrap();
    let first = run(&f);
    g.on_time();
    let writes = |n: usize, f: &mut Folder<NoZones>| {
        for i in 0..20 {
            g.commit(n, &[(key(3, i), Some(vec![3]))]);
            g.maintain(n, f).unwrap();
        }
    };
    writes(0, &mut f);
    assert_eq!(run(&f), first);
    drop(f);
    g.elect(1);
    let mut f = g.folder(1);
    writes(1, &mut f);
    assert_eq!(run(&f), first);
    assert!(stored(&f) > 1_000_000);
    g.keys.grant(2);
    writes(1, &mut f);
    assert!(stored(&f) < 10_000);
}

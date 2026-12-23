//! AC-133: files that a later leader compacted away and deleted under a leader that still reads:
//! its reads go on in the current files, or fail if the versions they need are gone.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::ops::Bound::{Excluded, Included};
use std::time::Duration;

use cell::Cell;
use common::{begin, key, run};
use pscale_blob::{Faults, Op, Priority};
use pscale_bucket::store::sst_key;
use pscale_bucket::{Fence, Manifests};
use pscale_clock::Timestamp;
use pscale_fold::compact::Policy;
use pscale_fold::{Folder, Tenure};
use pscale_store::{Chunk, Settings, Store, StoreError, Txn};
use pscale_txn::{Isolation, TxnError, View};

const ROWS: u32 = 4_000;

fn row(i: u32) -> Vec<u8> {
    key(&format!("{i:05}"))
}

/// Writes every row with `v` and folds it into files of their own.
async fn write_and_fold(c: &Cell, s: &Store, v: u8) {
    let t = begin(s, Isolation::ReadCommitted);
    for i in 0..ROWS {
        t.write(&row(i), Some(&[v; 40])).unwrap();
    }
    t.commit().await.unwrap();
    c.clock.jump(Duration::from_secs(16 * 60));
    s.maintain().await.unwrap();
}

/// A cell whose store folds and never compacts.
fn cell() -> Cell {
    let mut c = Cell::default();
    c.fold = pscale_fold::Settings::default();
    c.fold.flush.block_size = 1 << 10;
    c.fold.policy.l0_merge_files = 20;
    c
}

/// The leader of a later term on another node merges all files into new ones, keeping no version
/// below the newest folded, and deletes the old ones.
async fn usurp(c: &mut Cell) {
    usurp_in(c, 99).await
}

/// The same in `term`: that of the store's own leader shows what follows if its next fold is
/// installed on top all the same.
async fn usurp_in(c: &mut Cell, term: u64) {
    let mut shared = c.shared(2);
    shared.settings.policy = Policy {
        l0_ratio_pct: 0,
        l0_merge_files: 1,
        ..Policy::default()
    };
    let bucket = c.layout.buckets().next().unwrap();
    let manifests = Manifests::new(
        shared.manifests.clone(),
        shared.storage.keys.clone(),
        shared.mac.clone(),
        bucket,
        2,
        99,
    );
    let tenure = Tenure::new(Fence { epoch: 1, term });
    let mut f = Folder::new(
        shared.storage,
        manifests,
        tenure,
        shared.settings,
        shared.zones,
        Default::default(),
    )
    .unwrap();
    f.load(0).await.unwrap();
    let day = 86_400_000_000;
    let [now, later] = [400 * day, 401 * day].map(|t| Timestamp::from_parts(t, 0));
    let plan = f.compaction(None, now).expect("two files to merge");
    assert!(f.compact(&plan, 77, &[], now).await.unwrap());
    let before = c.objects.served(Op::Delete);
    assert_eq!(f.sweep(later).await.unwrap(), None);
    assert_eq!(c.objects.served(Op::Delete), before + 2);
}

async fn get(t: &Txn, v: View, k: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
    t.read(v, k, |v| v.map(<[u8]>::to_vec)).await
}

/// Scans every row, calling `between` after the first chunk.
async fn scan(t: &Txn, v: View, between: impl AsyncFnOnce()) -> Result<Vec<u8>, StoreError> {
    let (mut chunk, mut between) = (Chunk::new(), Some(between));
    let mut seen = Vec::new();
    let (from, to) = (key(""), key("~"));
    loop {
        t.scan(v, Included(&from), Excluded(&to), &mut chunk)
            .await?;
        for i in 0..chunk.len() {
            assert_eq!(
                chunk.row(i).0,
                row(seen.len() as u32),
                "in order, each once"
            );
            seen.push(chunk.row(i).1[0]);
        }
        if !chunk.more() {
            return Ok(seen);
        }
        if let Some(f) = between.take() {
            assert!(!seen.is_empty() && seen.len() < ROWS as usize / 2);
            f().await;
        }
    }
}

/// A store with two generations of every row in files, and two snapshots: after the first, which
/// no memory holds, and after both.
async fn two_generations(c: &mut Cell) -> (Store, [Txn; 2]) {
    let s = c.open(Settings::default());
    write_and_fold(c, &s, 1).await;
    let mut o = pscale_txn::BeginOptions::new(Isolation::RepeatableRead);
    o.read_only = true;
    let old = s.begin(o, Default::default()).unwrap();
    old.view().unwrap();
    write_and_fold(c, &s, 2).await;
    let new = s.begin(o, Default::default()).unwrap();
    new.view().unwrap();
    (s, [old, new])
}

#[test]
fn a_point_read_goes_on_in_the_files_that_replaced_its_own() {
    run(async {
        let mut c = cell();
        let (s, [old, new]) = two_generations(&mut c).await;
        let (at_old, at_new) = (old.view().unwrap(), new.view().unwrap());
        // The files' metadata is cached, their blocks are not.
        assert_eq!(get(&new, at_new, &row(0)).await, Ok(Some(vec![2; 40])));
        assert_eq!(get(&old, at_old, &row(0)).await, Ok(Some(vec![1; 40])));
        usurp(&mut c).await;
        for i in [ROWS / 2, ROWS - 1] {
            assert_eq!(get(&new, at_new, &row(i)).await, Ok(Some(vec![2; 40])));
        }
        // The compaction kept nothing for a snapshot it did not know of.
        let gone = Err(StoreError::Txn(TxnError::SerializationFailure));
        assert_eq!(get(&old, at_old, &row(ROWS / 3)).await, gone);
        // A new statement reads on too.
        let t = begin(&s, Isolation::ReadCommitted);
        let v = t.read_latest(&row(ROWS / 4), |v| v.map(|v| v[0])).await;
        assert_eq!(v, Ok(Some(2)));
    });
}

/// Where the last keys begin is asked before a scan from there: a file it cannot read is not taken
/// for one without keys, which would have the whole range read.
#[test]
fn a_tail_is_found_in_the_files_that_replaced_its_own_or_fails() {
    run(async {
        let mut c = cell();
        let (_s, [_old, new]) = two_generations(&mut c).await;
        let (from, to) = (key(""), key("~"));
        let tail = || new.tail(Included(&from), Excluded(&to), 100);
        c.objects.set_faults(Faults {
            server_error: 1.0,
            ..Faults::NONE
        });
        assert!(tail().await.is_err());
        c.objects.set_faults(Faults::NONE);
        usurp(&mut c).await;
        let at = tail()
            .await
            .unwrap()
            .expect("there are more keys than that");
        assert!(at > row(ROWS / 2) && at < row(ROWS - 50), "{at:?}");
    });
}

#[test]
fn a_scan_goes_on_in_the_files_that_replaced_its_own() {
    run(async {
        let mut c = cell();
        let (_s, [old, new]) = two_generations(&mut c).await;
        let v = new.view().unwrap();
        let rows = scan(&new, v, async || usurp(&mut c).await).await;
        assert!(rows == Ok(vec![2; ROWS as usize]));
        let v = old.view().unwrap();
        let gone = Err(StoreError::Txn(TxnError::SerializationFailure));
        assert!(scan(&old, v, async || ()).await == gone);
    });
}

#[test]
fn a_scan_that_outlives_folds_and_compactions_of_its_own_leader_is_not_refused() {
    run(async {
        let mut c = cell();
        c.fold.policy.l0_merge_files = 2;
        c.fold.policy.l0_ratio_pct = 0;
        c.fold.retire_after = Duration::from_secs(1);
        let s = c.open(Settings::default());
        write_and_fold(&c, &s, 1).await;
        let t = begin(&s, Isolation::RepeatableRead);
        let v = t.view().unwrap();
        let rows = scan(&t, v, async || {
            for n in 2..6 {
                write_and_fold(&c, &s, n).await;
            }
        })
        .await;
        assert!(rows == Ok(vec![1; ROWS as usize]));
        // Once it is over, what only it needed goes.
        t.rollback();
        for n in 6..9 {
            write_and_fold(&c, &s, n).await;
        }
        assert!(c.objects.served(Op::Delete) > 0);
    });
}

#[test]
fn a_file_missing_though_the_manifest_names_it_is_an_error() {
    run(async {
        let mut c = cell();
        let s = c.open(Settings::default());
        write_and_fold(&c, &s, 1).await;
        let t = begin(&s, Isolation::ReadCommitted);
        let v = t.view().unwrap();
        get(&t, v, &row(0)).await.unwrap();
        let shared = c.shared(3);
        let bucket = c.layout.buckets().next().unwrap();
        let mut manifests = Manifests::new(
            shared.manifests.clone(),
            shared.storage.keys.clone(),
            shared.mac.clone(),
            bucket,
            3,
            0,
        );
        let now = manifests.load(Fence { epoch: 9, term: 9 }).await.unwrap();
        let object = sst_key(bucket, now.unwrap().manifest.set.ssts[0].id);
        let blob = &shared.storage.blob;
        blob.delete(&object, Priority::Background).await.unwrap();
        let e = get(&t, v, &row(ROWS / 2)).await.unwrap_err();
        assert_eq!(e.sqlstate(), "58030");
    });
}

/// Two generations in files, a third in memory only. A scan of it loses its files after its first
/// chunk, and the leader folds the third away before or after the scan has found replacements.
async fn fold_beside_replacement(fold_first: bool) {
    let mut c = cell();
    c.fold.policy.l0_ratio_pct = 1_000_000;
    let (s, txns) = two_generations(&mut c).await;
    drop((txns, s));
    let s = c.open(Settings::default());
    let t = begin(&s, Isolation::ReadCommitted);
    for i in 0..ROWS {
        t.write(&row(i), Some(&[3; 40])).unwrap();
    }
    t.commit().await.unwrap();
    let t = begin(&s, Isolation::RepeatableRead);
    let v = t.view().unwrap();
    let (mut chunk, mut chunks, mut seen) = (Chunk::new(), 0, Vec::new());
    let (from, to) = (key(""), key("~"));
    loop {
        t.scan(v, Included(&from), Excluded(&to), &mut chunk)
            .await
            .unwrap();
        seen.extend((0..chunk.len()).map(|i| chunk.row(i).1[0]));
        if !chunk.more() {
            break;
        }
        chunks += 1;
        if chunks == 1 {
            usurp_in(&mut c, 1).await;
        }
        if chunks == if fold_first { 1 } else { 2 } {
            c.clock.jump(Duration::from_secs(16 * 60));
            let _ = s.maintain().await;
        }
    }
    assert!(chunks > 2);
    assert!(seen == vec![3; ROWS as usize]);
}

#[test]
fn a_scan_leaves_the_replacements_once_its_leader_shows_newer_files() {
    run(fold_beside_replacement(false));
}

#[test]
fn a_scan_whose_leader_folds_before_it_misses_its_files_loses_no_row() {
    run(fold_beside_replacement(true));
}

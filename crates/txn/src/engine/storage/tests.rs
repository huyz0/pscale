//! When a bucket is to be folded, and what the engine counts: at each bound and one short of it.

use super::*;
use crate::{
    BeginOptions, Commit, CommitLog, CommitRecord, Insert, Isolation, Layout, Memory, Settings,
    Step, TxnError,
};
use pscale_sim::SimTime;
use std::time::Duration;

/// A log that keeps nothing.
pub(in crate::engine) struct Nowhere;

impl CommitLog for Nowhere {
    fn append(&mut self, _: &CommitRecord) {}
}

const AGE: Duration = Duration::from_secs(60);

pub(super) fn settings() -> Settings {
    Settings {
        fold_bytes: usize::MAX,
        fold_age: AGE,
        memtable_max_bytes: usize::MAX,
        ..Settings::default()
    }
}

/// Two buckets: 1 from database 0, 2 from database 10.
pub(super) fn engine(settings: Settings) -> Engine {
    Engine::with_files(settings, Timestamp::ZERO, &Layout::new([(0, 1), (10, 2)]))
}

fn at(secs: u64) -> SimTime {
    SimTime::from_nanos(secs * 1_000_000_000)
}

/// Commits `len` bytes to `db` at log index `i`.
fn put(e: &mut Engine, db: u64, i: u64, len: usize) {
    e.logged(i);
    e.replay(&CommitRecord {
        txn: 0,
        commit_ts: Timestamp::from_u64(i),
        writes: vec![(Box::from(&db.to_be_bytes()[..]), Some(vec![1; len].into()))],
        filled: Default::default(),
    })
    .unwrap();
}

fn active(e: &Engine, bucket: u64) -> usize {
    e.data.bucket(bucket).unwrap().parts.active().bytes()
}

#[test]
fn a_bucket_is_due_at_its_bytes() {
    let mut e = engine(settings());
    put(&mut e, 1, 1, 100);
    let bytes = active(&e, 1);
    for (fold_bytes, due) in [(bytes + 1, false), (bytes, true)] {
        e.settings.fold_bytes = fold_bytes;
        assert_eq!((e.fold_due(1), e.wants_folder(1)), (due, due));
    }
    assert!(!e.fold_due(2), "an empty bucket");
    assert!(!e.fold_due(3), "another group's");
    e.park(1, 2);
    assert!(!e.fold_due(1), "it lacks a commit");
}

/// The age is that of the oldest commit since the last freeze.
#[test]
fn a_bucket_is_due_at_its_age() {
    let mut e = engine(settings());
    e.advance(at(100));
    put(&mut e, 1, 1, 100);
    e.advance(at(130));
    put(&mut e, 1, 2, 100);
    e.advance(at(159));
    assert!(!e.fold_due(1));
    e.advance(at(160));
    assert!(e.fold_due(1));
    e.freeze(1, 3, 1, 0);
    assert!(!e.fold_due(1));
    put(&mut e, 1, 4, 100);
    e.advance(at(219));
    assert!(!e.fold_due(1));
    e.advance(at(220));
    assert!(e.fold_due(1));
}

/// A commit's writes, in one bucket and in two, are counted as if each had come alone.
#[test]
fn a_commit_of_many_rows_counts_as_its_writes_do() {
    let key = |db: u64, i: u64| [db.to_be_bytes(), i.to_be_bytes()].concat().into();
    let rows = |dbs: &[u64]| -> Vec<crate::Write> {
        let row =
            |db| (0..40u64).map(move |i| (key(db, i), (i % 7 > 0).then(|| [1; 9][..].into())));
        dbs.iter().copied().flat_map(row).collect()
    };
    for dbs in [&[1][..], &[11], &[1, 11], &[1, 2]] {
        let (mut list, mut each) = (engine(settings()), engine(settings()));
        // Rows that are new, then the same rows.
        for i in 1..=2 {
            let ts = Timestamp::from_u64(i);
            for e in [&mut list, &mut each] {
                e.advance(at(100 * i));
                e.logged(i);
            }
            list.apply_all(ts, rows(dbs)).unwrap();
            for (key, value) in rows(dbs) {
                each.apply(key, ts, value).unwrap();
            }
            let counts = |e: &Engine| {
                let bucket = |b| {
                    let b = e.data.bucket(b).unwrap();
                    let active = b.parts.active();
                    let ledger = format!("{:?}", b.ledger);
                    (b.since, active.bytes(), active.versions(), ledger)
                };
                (e.memory_bytes(), bucket(1), bucket(2))
            };
            assert_eq!(counts(&list), counts(&each), "{dbs:?}");
        }
        let first = if dbs[0] == 11 { 2 } else { 1 };
        assert_eq!(list.data.bucket(first).unwrap().since, at(100));
    }
}

/// Past half of the memory's bound the largest bucket is folded, and no other.
#[test]
fn the_largest_bucket_is_due_when_memory_is_half_full() {
    let mut e = engine(settings());
    put(&mut e, 1, 1, 100);
    put(&mut e, 11, 2, 300);
    let all = active(&e, 1) + active(&e, 2);
    for (bound, due) in [(2 * all, false), (2 * all - 2, true)] {
        e.settings.memtable_max_bytes = bound;
        assert_eq!((e.fold_due(1), e.fold_due(2)), (false, due));
    }
    // What is not due is not what a fold would free.
    e.freeze(1, 3, 1, 0);
    let frozen = e.fold_frees(1);
    put(&mut e, 1, 4, 100);
    assert_eq!((e.fold_frees(1), e.fold_due(1)), (frozen, false));
}

/// A frozen part or an unsettled record is work until the files hold it; a part that lacks a
/// commit is none.
#[test]
fn a_folder_is_wanted_until_everything_is_settled() {
    let mut e = engine(settings());
    assert!(!e.wants_folder(1) && !e.wants_folder(3));
    put(&mut e, 1, 1, 100);
    assert!(!e.wants_folder(1));
    e.freeze(1, 2, 1, 7);
    assert!(e.wants_folder(1) && !e.wants_folder(2));
    let installed = |freeze_index, settled| Installed {
        bucket: 1,
        freeze_index,
        folds: Vec::new(),
        floor: Timestamp::from_u64(1 << 40),
        settled,
        purge: 0,
        needs: u64::MAX,
    };
    // Folded and not settled, then settled.
    e.installed(&installed(2, 0), 3);
    assert_eq!((e.folded(1), e.wants_folder(1)), (2, true));
    e.installed(&installed(2, 2), 4);
    assert!(!e.wants_folder(1));
    assert!(e.floor() >= Timestamp::from_u64(1 << 40));
    // A follower's memory goes by the record.
    let bytes = e.memory_bytes();
    assert!(bytes > 0);
    e.trim(false);
    assert_eq!((e.memory_bytes(), e.take_gone().len()), (0, 1));
    // A claim beside a part that lacks a commit.
    e.park(1, 5);
    e.freeze(1, 6, 1, 8);
    assert!(!e.wants_folder(1));
}

/// A part frozen at the very record that was skipped first lacks nothing before it.
#[test]
fn a_part_is_whole_up_to_the_first_skipped_record() {
    let mut e = engine(settings());
    put(&mut e, 1, 1, 100);
    e.freeze(1, 5, 1, 0);
    e.park(1, 6);
    assert_eq!(e.data.bucket(1).unwrap().whole().len(), 1);
    let mut e = engine(settings());
    put(&mut e, 1, 1, 100);
    e.park(1, 5);
    e.freeze(1, 5, 1, 0);
    assert!(e.data.bucket(1).unwrap().whole().is_empty());
}

/// What came before a gap is folded all the same; a record in the gap's own entry is kept back.
#[test]
fn a_gap_keeps_back_only_what_is_in_it() {
    let mut e = engine(settings());
    put(&mut e, 1, 1, 100);
    e.freeze(1, 2, 1, 7);
    e.park(1, 5);
    e.compact(1, 5, 1, 8, 1);
    assert!(e.wants_folder(1));
    let work = e.fold_work(1).unwrap();
    assert_eq!(work.frozen.len(), 1);
    let claims: Vec<u64> = work.claims.iter().map(|c| c.index).collect();
    assert_eq!(claims, [2]);
    assert_eq!(work.known.claims.len(), 2);
}

/// A bucket's gap closes with the install record that covers its last skipped commit.
#[test]
fn a_gap_closes_once_the_files_hold_it() {
    let mut e = engine(settings());
    e.park(1, 5);
    for (freeze_index, open) in [(4, true), (5, false)] {
        let i = Installed {
            bucket: 1,
            freeze_index,
            folds: Vec::new(),
            floor: Timestamp::ZERO,
            settled: 0,
            purge: 0,
            needs: u64::MAX,
        };
        e.installed(&i, freeze_index + 5);
        assert_eq!(e.data.bucket(1).unwrap().parked.is_some(), open);
    }
}

/// Commits with writes are refused past the bound, not at it; reads go on.
#[test]
fn commits_are_refused_past_the_memory_s_bound() {
    let mut e = engine(settings());
    e.show(1, None);
    e.show(2, None);
    put(&mut e, 1, 1, 100);
    let bytes = e.memory_bytes();
    let mut commit = |bound, write: bool| {
        e.settings.memtable_max_bytes = bound;
        let id = e.begin(BeginOptions::new(Isolation::ReadCommitted));
        if write {
            let k = 2u64.to_be_bytes();
            assert_eq!(e.write(id, &k, Some(b"v"), false), Ok(Step::Done(())));
            assert_eq!(e.memory_bytes(), bytes + e.buffered);
            assert!(e.buffered > 0);
        }
        let r = e.commit(id, &mut Nowhere);
        if let Ok(Commit::Pending(_)) = r {
            e.abort_committing(id);
        }
        r
    };
    assert!(matches!(commit(bytes, true), Ok(Commit::Pending(_))));
    assert_eq!(commit(bytes - 1, true), Err(TxnError::OutOfMemory));
    assert!(matches!(commit(bytes - 1, false), Ok(Commit::Done(_))));
    let mut e = Engine::new(settings(), Timestamp::ZERO);
    e.settings.memtable_max_bytes = 0;
    put(&mut e, 1, 1, 100);
    assert!(!e.memory_is_full(), "data never folded has another bound");
}

/// A new leadership asks for every bucket's files again; data kept in memory only has none.
#[test]
fn files_are_forgotten_with_the_leadership() {
    let mut e = engine(settings());
    assert!(e.stored() && e.files_unknown(1) && !e.files_unknown(3));
    e.show(1, None);
    assert!(!e.files_unknown(1) && e.files_unknown(2));
    e.forget_files();
    assert!(e.files_unknown(1));
    let mut e = Engine::new(settings(), Timestamp::ZERO);
    e.forget_files();
    assert!(!e.stored() && !e.files_unknown(1));
}

/// Two answers of memory are equal if they lead to the same files, bucket and time.
#[test]
fn bases_are_equal_by_their_files() {
    let e = engine(settings());
    let base = |db: u64, ts| match e.data.get(&db.to_be_bytes(), Timestamp::from_u64(ts)) {
        Memory::Below(b) => b,
        Memory::Has(_) => panic!("nothing is in memory"),
    };
    assert_eq!(base(1, 5), base(2, 5));
    assert_ne!(base(1, 5), base(1, 6));
    assert_ne!(base(1, 5), base(11, 5));
}

/// A range meets the buckets its keys are in: an excluded end is not one of them.
#[test]
fn a_range_meets_the_buckets_of_its_keys() {
    use std::ops::Bound::{Excluded, Included, Unbounded};
    let e = engine(settings());
    let (one, ten) = (1u64.to_be_bytes(), 10u64.to_be_bytes());
    assert!(e.data.is_one(Included(&one), Excluded(&ten)));
    assert!(!e.data.is_one(Included(&one), Included(&ten)));
    assert!(
        !e.data
            .is_one(Included(&one), Excluded(&11u64.to_be_bytes()))
    );
    assert!(!e.data.is_one(Included(&one), Unbounded));
    assert!(!e.data.is_one(Unbounded, Included(&ten)));
    assert!(e.data.is_one(Included(&ten), Unbounded));
}

#[test]
fn the_buckets_are_named_in_key_order() {
    let e = engine(settings());
    assert_eq!(e.buckets().collect::<Vec<_>>(), [1, 2]);
}

/// A moved row is charged its overhead, its old key twice and its new one once.
#[test]
fn a_moved_row_is_charged_its_keys() {
    use crate::engine::row::move_bytes;
    let empty = move_bytes(b"", None);
    assert!(empty > 0);
    assert_eq!(move_bytes(b"abc", None), empty + 6);
    assert_eq!(move_bytes(b"abc", Some(b"defgh")), empty + 11);
}

/// A freeze may be folded by the leader of every term since, in every bucket.
#[test]
fn a_new_term_may_fold_what_is_unsettled() {
    let mut e = engine(settings());
    for (db, bucket, i) in [(1, 1, 1), (11, 2, 3)] {
        put(&mut e, db, i, 100);
        e.freeze(bucket, i + 1, 1, 7);
    }
    e.log_term(3);
    for bucket in [1, 2] {
        let terms = |c: &pscale_fold::Claim| c.terms.clone();
        let claims: Vec<_> = e.known(bucket).claims.iter().map(terms).collect();
        assert_eq!(claims, [[1, 3]]);
    }
}

/// The log is needed from the first commit no file holds, of whichever bucket.
#[test]
fn the_log_is_needed_from_the_oldest_unfolded_commit() {
    let mut e = engine(settings());
    e.log_from(4);
    e.log_from(5);
    assert_eq!((e.known(1).from, e.log_needed_from()), (4, 0));
    put(&mut e, 1, 6, 100);
    put(&mut e, 11, 5, 100);
    let floor = Installed {
        bucket: 1,
        freeze_index: 0,
        folds: Vec::new(),
        floor: Timestamp::ZERO,
        settled: 0,
        purge: 0,
        needs: u64::MAX,
    };
    e.installed(&floor, 9);
    assert_eq!(e.log_needed_from(), 5);
    e.freeze(2, 10, 1, 0);
    let i = Installed {
        bucket: 2,
        freeze_index: 10,
        settled: 10,
        ..floor
    };
    e.installed(&i, 11);
    assert_eq!(e.log_needed_from(), 6);
}

mod testkit {
    use pscale_sst as sst;
    include!("../../../../sst/src/testkit.rs");
}

/// Two sets of files, both of a manifest that names none.
fn two_files() -> [Arc<Files>; 2] {
    two_files_through([0, 0])
}

/// The same, folded through these timestamps.
pub(in crate::engine) fn two_files_through(folded: [u64; 2]) -> [Arc<Files>; 2] {
    use pscale_blob::{Blob, BlobSettings, MemStore, VirtualTime};
    use pscale_cache::{Cache, CacheSettings, PageLock, PageSettings};
    let time = Arc::new(VirtualTime::new());
    let store = Arc::new(MemStore::new(time.clone(), 1));
    let blob = Blob::new(store, time, BlobSettings::default(), 1);
    let small = CacheSettings {
        ram_data_bytes: 1 << 20,
        ram_meta_bytes: 1 << 20,
        ram_shards: 1,
        pages: PageSettings {
            arena_bytes: 2 << 20,
            overflow_bytes: 16 << 20,
            span_bytes: 0,
            lock: PageLock::AllowUnlocked,
        },
        ..CacheSettings::default()
    };
    let cache = Cache::new(blob, None, &small).unwrap();
    folded.map(|folded_through| {
        let keys = Arc::new(testkit::TestKeys::new());
        let manifest = pscale_bucket::Manifest {
            folded_through,
            ..Default::default()
        };
        Arc::new(Files::new(Arc::new(manifest), &cache, keys))
    })
}

/// A node cannot check a snapshot against commits that its log no longer had when it started. With
/// the whole log it can, and what is folded later it has seen.
#[test]
fn only_the_first_files_beside_a_cut_log_hold_unseen_commits() {
    for (from, unseen) in [(1, 0), (2, 50)] {
        let mut e = engine(settings());
        e.log_from(from);
        for files in two_files_through([50, 90]) {
            e.show(1, Some(files));
            let dropped = e.data.bucket(1).unwrap().dropped;
            assert_eq!(dropped, Timestamp::from_u64(unseen), "{from}");
        }
    }
}

fn begin(e: &mut Engine) -> TxnId {
    e.begin(BeginOptions::new(Isolation::ReadCommitted))
}

/// What was read of a key counts only for the files it was read from.
#[test]
fn a_unique_insert_asks_again_once_the_files_changed() {
    let [old, new] = two_files();
    let mut e = engine(settings());
    e.show(1, Some(new.clone()));
    let key = 1u64.to_be_bytes();
    let mut insert = |files: &Arc<Files>, live: bool| {
        let id = begin(&mut e);
        let known = crate::Known {
            files: files.clone(),
            value: live.then(Vec::new),
        };
        let r = e.insert_unique(id, &key, b"v", Some(&known));
        e.rollback(id).unwrap();
        r.unwrap()
    };
    let has = |i| Step::Done(Memory::Has(i));
    assert_eq!(insert(&new, true), has(Insert::Exists));
    assert_eq!(insert(&new, false), has(Insert::Inserted));
    let asked = Step::Done(Memory::Below(crate::Base {
        bucket: 1,
        files: Some(new.clone()),
        ts: Timestamp::MAX,
    }));
    assert_eq!(insert(&old, true), asked);
    assert_eq!(insert(&old, false), asked);
}

/// A chunk of a scan waits for a commit below its snapshot that is not durable yet, in its range
/// alone; one that reads the newest versions sees what is committed and waits for nothing.
#[test]
fn a_chunk_waits_for_a_commit_in_progress_below_it() {
    let mut e = engine(settings());
    e.show(1, None);
    let [a, b, c] = [1u64, 2, 3].map(u64::to_be_bytes);
    put(&mut e, 1, 1, 10);
    let w = begin(&mut e);
    assert_eq!(e.write(w, &b, Some(b"v"), false), Ok(Step::Done(())));
    let commit = e.commit(w, &mut Nowhere);
    assert!(matches!(commit, Ok(Commit::Pending(_))));
    let r = begin(&mut e);
    let view = e.view(r).unwrap();
    let rows = |e: &mut Engine, view: crate::View, end: &[u8]| {
        let range = pscale_sst::KeyRange::new(&a, end);
        let mut scan = pscale_bucket::MergeScan::new(range, view.ts());
        scan.chunk(|range, rows| match e.scan_chunk(r, view, range, rows) {
            Ok(Step::Done(Memory::Has(files))) => Ok(files),
            _ => Err(()),
        })
        .ok()?;
        let mut n = 0;
        while let pscale_bucket::At::Row = scan.advance().unwrap() {
            n += 1;
        }
        Some(n)
    };
    assert_eq!(rows(&mut e, view, &c), None);
    assert_eq!(rows(&mut e, view, &b), Some(1));
    assert_eq!(rows(&mut e, Engine::newest(), &c), Some(1));
    e.on_durable(w);
    assert_eq!(rows(&mut e, view, &c), Some(2));
}

#[test]
fn a_bucket_holds_the_databases_up_to_the_next_ones_first() {
    let layout = Layout::new([(3, 1), (10, 2), (11, 3)]);
    let of = |db| layout.bucket_of(db);
    assert_eq!([0, 3, 9, 10, 11, u64::MAX].map(of), [1, 1, 1, 2, 3, 3]);
}

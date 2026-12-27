//! A node that skipped a commit or a prepare, since it may not read its database, folds nothing
//! that lacks it.

use pscale_clock::Timestamp;
use pscale_fold::{Installed, Record};
use pscale_raft::{Index, NodeId, ProposeError, Term};
use pscale_txlog::{Applied, Batch, ConfigRequest, Dropped, GroupId, Host, SealError};
use pscale_txn::{Branch, CommitRecord, Layout, Outcome, Replica, Settings, TxnId};

const G: GroupId = 7;
const BUCKET: u64 = 1;
const DB: u64 = 5;

struct Quiet;

impl Host for Quiet {
    fn send(&mut self, _: NodeId, _: Batch) {}
    fn sync(&mut self) {}
    fn reset(&mut self, _: GroupId) {}
    fn apply(&mut self, _: Applied<'_>) {}
    fn proposed(&mut self, _: GroupId, _: u64, _: Term, _: Index) {}
    fn dropped(&mut self, _: GroupId, _: u64, _: Dropped) {}
    fn config(&mut self, _: ConfigRequest) {}
    fn fault(&mut self, _: GroupId, _: Index, _: SealError) {}
    fn change_refused(&mut self, _: GroupId, _: ProposeError) {}
    fn parked(&mut self, _: GroupId, _: Index, _: u64) {}
}

fn apply(r: &mut Replica, index: Index, db: u64, data: &[u8]) {
    r.host(&mut Quiet).apply(Applied {
        group: G,
        term: 1,
        index,
        ordinal: 0,
        db,
        data,
    });
}

fn storage(r: &mut Replica, index: Index, record: &Record) {
    let mut data = Vec::new();
    record.encode(&mut data);
    apply(r, index, 0, &data);
}

fn row() -> (Box<[u8]>, Option<Box<[u8]>>) {
    let key: Box<[u8]> = DB.to_be_bytes().into();
    (key, Some(Box::from(&b"v"[..])))
}

fn commit(r: &mut Replica, index: Index) {
    let record = CommitRecord {
        txn: TxnId::default(),
        commit_ts: Timestamp::from_u64(index << 20),
        writes: vec![row()],
        filled: Default::default(),
    };
    let mut data = Vec::new();
    record.encode_into(&mut data);
    apply(r, index, DB, &data);
}

fn freeze(r: &mut Replica, index: Index) {
    let base = u128::from(index) << 64;
    let bucket = BUCKET;
    storage(r, index, &Record::Freeze { bucket, base });
}

/// The freezes a folder is given; it hears of the records of those alone, or it would call the
/// others settled.
fn given(r: &mut Replica) -> Vec<Index> {
    let work = r.fold_work(BUCKET).unwrap();
    let frozen: Vec<Index> = work.frozen.iter().map(|f| f.index()).collect();
    let claims = work.claims.iter().map(|c| c.index);
    assert!(claims.eq(frozen.iter().copied().filter(|i| *i > work.folded)));
    frozen
}

/// An install record of a leader that skipped nothing.
fn installed(r: &mut Replica, index: Index, freeze_index: Index, needs: Index) {
    let record = Record::Installed(Installed {
        bucket: BUCKET,
        freeze_index,
        folds: Vec::new(),
        floor: Timestamp::ZERO,
        settled: freeze_index,
        needs,
        purge: 0,
    });
    storage(r, index, &record);
}

#[test]
fn a_part_that_lacks_a_skipped_commit_is_not_folded_until_the_files_hold_it() {
    let mut r = Replica::with_files(Settings::default(), G, &Layout::one(BUCKET));
    commit(&mut r, 1);
    freeze(&mut r, 2);
    commit(&mut r, 3);
    r.host(&mut Quiet).parked(G, 4, DB);
    r.host(&mut Quiet).parked(G, 6, DB);
    // The leader that had the key froze it, and died.
    freeze(&mut r, 7);
    assert_eq!(given(&mut r), [2]);
    installed(&mut r, 8, 2, 3);
    commit(&mut r, 9);
    freeze(&mut r, 10);
    drop(r.take_gone());
    assert!(!given(&mut r).contains(&7) && !given(&mut r).contains(&10));
    // Another with the key folds it: nothing is missing any more.
    installed(&mut r, 11, 7, 9);
    assert!(given(&mut r).contains(&10));
    assert!(r.take_fault().is_none());
}

/// The outcome, at `index`, of the `id`-th prepare at 9.
fn outcome(r: &mut Replica, index: Index, id: TxnId, commit: bool) {
    let o = Outcome {
        branch: Branch {
            group: G,
            term: 1,
            id,
        },
        db: DB,
        prepared_at: 9,
        commit_ts: commit.then_some(Timestamp::from_u64(9 << 20)),
        others: vec![],
        keep_from: 0,
    };
    let mut data = Vec::new();
    o.encode_into(&mut data);
    apply(r, index, 0, &data);
}

/// A node that skipped the prepare at 9, after a commit before it.
fn skipped() -> Replica {
    let mut r = Replica::with_files(Settings::default(), G, &Layout::one(BUCKET));
    r.host(&mut Quiet).entry(G, 1, 5);
    commit(&mut r, 5);
    r.host(&mut Quiet).parked(G, 9, DB);
    r
}

/// Files that hold the freeze after a skipped prepare do not hold what it wrote.
#[test]
fn a_skipped_prepare_is_remembered_until_the_files_hold_its_outcome() {
    let mut r = skipped();
    commit(&mut r, 12);
    freeze(&mut r, 20);
    // The leader has the prepare, in doubt.
    installed(&mut r, 25, 20, 9);
    commit(&mut r, 26);
    freeze(&mut r, 27);
    assert!(!given(&mut r).contains(&27), "it may lack the outcome");
    outcome(&mut r, 30, 1, true);
    freeze(&mut r, 40);
    assert!(!given(&mut r).contains(&40), "it lacks the writes");
    installed(&mut r, 41, 27, 9);
    commit(&mut r, 43);
    freeze(&mut r, 44);
    assert!(!given(&mut r).iter().any(|i| *i >= 40));
    installed(&mut r, 45, 40, 43);
    assert!(given(&mut r).contains(&44), "nothing is missing");
    assert!(r.take_fault().is_none());
}

/// The outcome comes between a freeze and the record that it is folded.
#[test]
fn an_outcome_of_a_skipped_prepare_is_not_in_the_part_frozen_before_it() {
    let mut r = skipped();
    freeze(&mut r, 20);
    outcome(&mut r, 30, 1, true);
    installed(&mut r, 35, 20, 9);
    commit(&mut r, 36);
    freeze(&mut r, 40);
    assert!(!given(&mut r).contains(&40), "it lacks the writes");
    // Nor does it take versions for settled that the outcome may be among.
    assert_eq!(r.fold_work(BUCKET).unwrap().oldest, Some(Timestamp::ZERO));
    assert!(r.take_fault().is_none());

    // Nor when it aborts: the entry may hold a commit too, or another prepare.
    let mut r = skipped();
    freeze(&mut r, 20);
    outcome(&mut r, 30, 1, false);
    assert!(!given(&mut r).contains(&20));
    outcome(&mut r, 31, 2, true);
    commit(&mut r, 32);
    freeze(&mut r, 40);
    assert!(given(&mut r).is_empty());
    installed(&mut r, 45, 40, Index::MAX);
    commit(&mut r, 46);
    freeze(&mut r, 47);
    assert!(given(&mut r).contains(&47), "nothing is missing");
    assert!(r.take_fault().is_none());

    // One it neither skipped nor has is a fault still.
    let mut r = skipped();
    installed(&mut r, 10, 9, 10);
    outcome(&mut r, 30, 1, true);
    assert!(r.take_fault().is_some());
}

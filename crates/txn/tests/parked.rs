//! A node that skipped a commit, since it may not read its database, folds nothing that lacks it.

use pscale_clock::Timestamp;
use pscale_fold::{Installed, Record};
use pscale_raft::{Index, NodeId, ProposeError, Term};
use pscale_txlog::{Applied, Batch, ConfigRequest, Dropped, GroupId, Host, SealError};
use pscale_txn::{CommitRecord, Layout, Replica, Settings, TxnId};

const G: GroupId = 7;
const BUCKET: u64 = 1;
const DB: u64 = 5;

struct Quiet;

impl Host for Quiet {
    fn send(&mut self, _: NodeId, _: Batch) {}
    fn sync(&mut self) {}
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

fn commit(r: &mut Replica, index: Index) {
    let key: Box<[u8]> = DB.to_be_bytes().into();
    let record = CommitRecord {
        txn: TxnId::default(),
        commit_ts: Timestamp::from_u64(index << 20),
        writes: vec![(key, Some(Box::from(&b"v"[..])))],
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
    let installed = |freeze_index| {
        Record::Installed(Installed {
            bucket: BUCKET,
            freeze_index,
            folds: Vec::new(),
            floor: Timestamp::ZERO,
            settled: freeze_index,
            purge: 0,
        })
    };
    storage(&mut r, 8, &installed(2));
    commit(&mut r, 9);
    freeze(&mut r, 10);
    drop(r.take_gone());
    assert!(!given(&mut r).contains(&7) && !given(&mut r).contains(&10));
    // Another with the key folds it: nothing is missing any more.
    storage(&mut r, 11, &installed(7));
    assert!(given(&mut r).contains(&10));
    assert!(r.take_fault().is_none());
}

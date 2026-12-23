//! What a transaction does before it reads an index over rows (AC-56, AC-59): it waits for the
//! commits that its snapshot is to see, and SSI hears of the read.

mod common;

use common::{H, LEVELS, VecLog};
use pscale_sst::KeyRange;
use pscale_txn::Isolation::{ReadCommitted, Serializable};
use pscale_txn::{Commit, Step, TxnError};

fn range(from: &[u8], to: &[u8]) -> KeyRange {
    KeyRange {
        start: from.to_vec(),
        end: Some(to.to_vec()),
    }
}

/// The writer's commit is in the log, not yet durable.
#[test]
fn it_waits_for_a_commit_on_its_way_below_its_snapshot() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let w = h.begin(ReadCommitted);
        let early = h.begin(iso);
        let old = h.e.view(early).unwrap();
        h.write(w, b"1", b"11");
        let pending = h.e.commit(w, &mut VecLog(Vec::new())).unwrap();
        assert!(matches!(pending, Commit::Pending(_)));
        let r = h.begin(iso);
        let view = h.e.view(r).unwrap();
        let read = |h: &mut H, t, v, r| h.e.read_index(t, v, &r).unwrap();
        assert_eq!(read(&mut h, r, view, range(b"0", b"2")), Step::Wait(w));
        // Neither for one of other rows, nor for one it is not to see.
        assert_eq!(read(&mut h, r, view, range(b"2", b"9")), Step::Done(()));
        if iso != ReadCommitted {
            assert_eq!(read(&mut h, early, old, range(b"0", b"2")), Step::Done(()));
        }
        h.e.on_durable(w);
        assert!(h.woken().contains(&r));
        assert_eq!(read(&mut h, r, view, range(b"0", b"2")), Step::Done(()));
    }
}

/// Each reads all rows by an index, and writes one the other read.
#[test]
fn write_skew_through_an_index_is_refused() {
    let mut h = H::hermitage();
    let [t, u] = [(); 2].map(|()| h.begin(Serializable));
    for id in [t, u] {
        let view = h.e.view(id).unwrap();
        assert_eq!(
            h.e.read_index(id, view, &range(b"0", b"9")),
            Ok(Step::Done(()))
        );
    }
    h.write(t, b"1", b"11");
    h.commit(t);
    let failed = h.try_write(u, b"2", Some(b"21"));
    let ended = failed.and_then(|_| h.try_commit(u).map(|_| ()));
    assert_eq!(ended, Err(TxnError::SerializationFailure));
}

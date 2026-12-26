//! All rows of a table taken away at once (`TRUNCATE`, decision OQ-99) beside SERIALIZABLE transactions
//! that read them. The one that takes them away does so first of all, before it has a snapshot.

mod common;

use std::ops::Bound::{Excluded, Included};
use std::ops::ControlFlow;

use common::H;
use pscale_txn::Isolation::Serializable;
use pscale_txn::{Step, TxnError, TxnId};

/// The keys of the table's rows begin so.
const TABLE: &[u8] = b"rows of the table";
const ROW: &[u8] = b"rows of the table 1";
/// The key of a row that is not there, in another table.
const OTHER: &[u8] = b"other 1";

/// Reads a row, or all.
fn read(h: &mut H, id: TxnId, all: bool) {
    if !all {
        assert_eq!(h.read(id, ROW).as_deref(), Some("x"));
        return;
    }
    let (start, end) = (Included(TABLE), Excluded(&b"rows of the tablf"[..]));
    let step = h.e.scan(id, start, end, |_, _| ControlFlow::Continue(()));
    assert!(matches!(step, Ok(Step::Done(_))));
}

/// `id` writes to the other table and commits.
fn writes_other(h: &mut H, id: TxnId) -> Result<(), TxnError> {
    h.try_write(id, OTHER, Some(b"y"))?;
    h.try_commit(id).map(|_| ())
}

#[test]
fn of_two_that_miss_what_the_other_did_one_fails() {
    for all in [false, true] {
        for reader_first in [false, true] {
            let mut h = H::with(Default::default());
            h.setup(&[(ROW, b"x")]);
            let [reader, emptier] = [(); 2].map(|()| h.begin(Serializable));
            read(&mut h, reader, all);
            h.e.empty(emptier, TABLE).unwrap();
            assert_eq!(h.read(emptier, OTHER), None);
            h.write(emptier, b"catalog", b"1");
            let ends = match reader_first {
                true => {
                    let first = writes_other(&mut h, reader);
                    [first, h.try_commit(emptier).map(|_| ())]
                }
                false => {
                    let first = h.try_commit(emptier).map(|_| ());
                    [first, writes_other(&mut h, reader)]
                }
            };
            let refused = Err(TxnError::SerializationFailure);
            assert_eq!(ends, [Ok(()), refused], "{all} {reader_first}");
        }
    }
}

/// A third has seen the table empty and not what the reader did, who had seen its rows.
#[test]
fn a_reader_that_a_third_missed_fails() {
    for all in [false, true] {
        let mut h = H::with(Default::default());
        h.setup(&[(ROW, b"x")]);
        let [reader, emptier] = [(); 2].map(|()| h.begin(Serializable));
        read(&mut h, reader, all);
        h.e.empty(emptier, TABLE).unwrap();
        h.write(emptier, b"catalog", b"1");
        h.commit(emptier);
        let third = h.begin(Serializable);
        assert_eq!(h.read(third, b"catalog").as_deref(), Some("1"));
        assert_eq!(h.read(third, OTHER), None);
        h.commit(third);
        let end = writes_other(&mut h, reader);
        assert_eq!(end, Err(TxnError::SerializationFailure), "{all}");
    }
}

/// Without anything that it missed itself, each commits.
#[test]
fn a_reader_alone_is_no_reason_to_fail() {
    let mut h = H::with(Default::default());
    h.setup(&[(ROW, b"x")]);
    let [reader, emptier] = [(); 2].map(|()| h.begin(Serializable));
    read(&mut h, reader, true);
    h.e.empty(emptier, TABLE).unwrap();
    h.write(emptier, b"catalog", b"1");
    h.commit(emptier);
    writes_other(&mut h, reader).unwrap();
}

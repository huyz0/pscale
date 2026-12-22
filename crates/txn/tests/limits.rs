//! Bounds: the write-set and row-lock limit (`54000`) and the SSI budget (`53200`).

mod common;

use common::H;
use pscale_txn::Isolation::{ReadCommitted, Serializable};
use pscale_txn::LockMode::Update;
use pscale_txn::WaitPolicy::Block;
use pscale_txn::{RowLock, Settings, Step, TxnError};

fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

#[test]
fn a_write_set_past_its_limit_fails_with_54000() {
    let mut h = H::with(Settings {
        max_write_bytes: 150,
        ..Settings::default()
    });
    let t = h.begin(ReadCommitted);
    h.write(t, b"k", &[0; 40]);
    let err = h.try_write(t, b"j", Some(&[0; 40])).unwrap_err();
    assert_eq!((err, err.sqlstate()), (TxnError::WriteSetTooLarge, "54000"));
}

#[test]
fn siread_state_past_its_budget_fails_with_53200() {
    // 160 bytes per tracked transaction, 48 plus the key per SIREAD lock.
    let mut h = H::with(Settings {
        siread_budget: 160 + 2 * 49,
        ..Settings::default()
    });
    h.setup(&[(b"a", b"1"), (b"b", b"2"), (b"c", b"3")]);
    let t = h.begin(Serializable);
    assert_eq!(h.read(t, b"a"), s("1"));
    assert_eq!(h.read(t, b"b"), s("2"));
    let err = h.try_read(t, b"c").unwrap_err();
    assert_eq!(
        (err, err.sqlstate()),
        (TxnError::OutOfPredicateLocks, "53200")
    );
    assert_eq!(
        h.e.siread_bytes(),
        0,
        "the failed transaction released its state"
    );
    let t2 = h.begin(Serializable);
    assert_eq!(
        h.scan(t2),
        Ok(Step::Done(vec![
            ("a".into(), "1".into()),
            ("b".into(), "2".into()),
            ("c".into(), "3".into())
        ]))
    );
    let t3 = h.begin(Serializable);
    assert_eq!(
        h.try_read(t3, b"a"),
        Err(TxnError::OutOfPredicateLocks),
        "no room to track a second transaction"
    );
    h.commit(t2);
    assert_eq!(h.e.siread_bytes(), 0);
}

#[test]
fn an_open_transaction_cannot_make_ssi_state_grow_without_bound() {
    let mut h = H::with(Settings {
        siread_budget: 16 << 10,
        ..Settings::default()
    });
    h.setup(&[(b"1", b"10")]);
    let old = h.begin(Serializable);
    assert_eq!(h.read(old, b"1"), s("10"));
    let mut refused = false;
    for i in 0..10_000u32 {
        let t = h.begin(Serializable);
        match h.try_write(t, &i.to_be_bytes(), Some(b"v")) {
            Ok(_) => h.commit(t),
            Err(e) => {
                assert_eq!(e, TxnError::OutOfPredicateLocks);
                refused = true;
                break;
            }
        }
    }
    assert!(
        refused,
        "committed transactions the old one overlaps are bounded"
    );
    assert!(h.e.siread_bytes() <= 16 << 10);
    assert!(h.e.ssi_tracked() < 200);
    h.commit(old);
    assert_eq!(h.e.ssi_tracked(), 0);
}

#[test]
fn row_locks_count_against_the_write_set_limit() {
    let mut h = H::with(Settings {
        max_write_bytes: 200,
        ..Settings::default()
    });
    let t = h.begin(ReadCommitted);
    for i in 0..3u8 {
        assert_eq!(
            h.lock(t, &[i; 8], Update, Block),
            Ok(Step::Done(RowLock::Locked))
        );
    }
    let err = h.lock(t, &[9; 8], Update, Block).unwrap_err();
    assert_eq!(err, TxnError::WriteSetTooLarge);
}

#[test]
fn a_refused_edge_fails_the_transaction_that_would_add_it() {
    // Room for two tracked transactions and one SIREAD lock, not an edge.
    let mut h = H::with(Settings {
        siread_budget: 2 * 160 + 49 + 31,
        ..Settings::default()
    });
    h.setup(&[(b"a", b"1")]);
    let reader = h.begin(Serializable);
    assert_eq!(h.read(reader, b"a"), s("1"));
    let writer = h.begin(Serializable);
    let err = h.try_write(writer, b"a", Some(b"2")).unwrap_err();
    assert_eq!(
        (err, err.sqlstate()),
        (TxnError::OutOfPredicateLocks, "53200"),
        "the rw edge reader -> writer does not fit"
    );
    h.commit(reader);
    assert_eq!(h.e.siread_bytes(), 0);
}

#[test]
fn memory_counts_what_every_transaction_holds_until_it_ends() {
    let mut h = H::with(Settings {
        max_memory_bytes: 1_000,
        ..Settings::default()
    });
    h.setup(&[(b"a", &[1; 100])]);
    let data = h.e.memory_bytes();
    assert_eq!(data, h.e.memory().bytes());
    let [w, l, c] = [(); 3].map(|()| h.begin(ReadCommitted));
    h.write(w, b"b", &[0; 100]);
    let one = h.e.memory_bytes();
    assert!(one >= data + 100);
    let save = h.e.savepoint(w).unwrap();
    h.write(w, b"b", &[0; 200]);
    h.lock(l, b"a", Update, Block).unwrap();
    assert!(h.e.memory_bytes() >= one + 200 + 48);
    h.e.rollback_to(w, save).unwrap();
    h.e.rollback(l).unwrap();
    assert_eq!(h.e.memory_bytes(), one);
    // A record in the log is still held; a refused one is not.
    h.write(c, b"c", &[0; 100]);
    let two = h.e.memory_bytes();
    let mut log = common::VecLog::default();
    h.e.commit(c, &mut log).unwrap();
    assert_eq!(h.e.memory_bytes(), two);
    // Together they are full: the statement that would pass the bound fails, and lets go.
    let t = h.begin(ReadCommitted);
    let err = h.try_write(t, b"d", Some(&[0; 600])).unwrap_err();
    assert_eq!((err, err.sqlstate()), (TxnError::OutOfMemory, "53200"));
    assert_eq!(h.e.memory_bytes(), two);
    let err = h.try_write(t, b"d", None).unwrap_err();
    assert_eq!(err, TxnError::InFailedTransaction);
    assert!(h.e.abort_committing(c));
    assert_eq!(h.e.memory_bytes(), one);
    h.e.step_down();
    assert_eq!(h.e.memory_bytes(), data);
}

/// A key of 8 KiB and a value of 1 MiB are the largest.
#[test]
fn a_row_past_its_limits_fails_and_one_at_them_does_not() {
    const KEY: usize = 8 << 10;
    const VALUE: usize = 1 << 20;
    let mut h = H::with(Settings::default());
    for (key, value, fits) in [
        (KEY, VALUE, true),
        (KEY + 1, 1, false),
        (1, VALUE + 1, false),
    ] {
        let t = h.begin(ReadCommitted);
        let r = h.try_write(t, &vec![7; key], Some(&vec![1; value]));
        assert_eq!(r.err(), (!fits).then_some(TxnError::RowTooLarge));
        h.e.rollback(t).unwrap();
    }
}

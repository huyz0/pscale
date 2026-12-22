//! Hermitage's Postgres matrix (github.com/ept/hermitage, postgres.md) at
//! the key-value level, per isolation level. Each test names the anomaly and
//! asserts the outcome Postgres 17 gives, step by step.

mod common;

use common::{H, LEVELS};
use pscale_txn::Isolation::{ReadCommitted, Serializable};
use pscale_txn::{LockMode, RowLock, Step, TxnError, WaitPolicy};

fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

/// G0, write cycles: prevented at every level.
#[test]
fn g0_write_cycles_are_prevented() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        h.write(t1, b"1", b"11");
        assert_eq!(
            h.try_write(t2, b"1", Some(b"12")),
            Ok(Step::Wait(t1)),
            "{iso:?}"
        );
        h.write(t1, b"2", b"21");
        h.commit(t1);
        assert_eq!(h.woken(), vec![t2]);
        let retried = h.try_write(t2, b"1", Some(b"12"));
        if iso == ReadCommitted {
            assert_eq!(retried, Ok(Step::Done(())));
            h.write(t2, b"2", b"22");
            h.commit(t2);
            let t3 = h.begin(iso);
            assert_eq!((h.read(t3, b"1"), h.read(t3, b"2")), (s("12"), s("22")));
        } else {
            assert_eq!(retried, Err(TxnError::SerializationFailure), "{iso:?}");
        }
    }
}

/// G1a, aborted reads: prevented at every level.
#[test]
fn g1a_aborted_reads_are_prevented() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        h.write(t1, b"1", b"101");
        assert_eq!(h.read(t2, b"1"), s("10"));
        h.e.rollback(t1).unwrap();
        h.e.statement(t2).unwrap();
        assert_eq!(h.read(t2, b"1"), s("10"));
        h.commit(t2);
    }
}

/// G1b, intermediate reads: prevented at every level.
#[test]
fn g1b_intermediate_reads_are_prevented() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        h.write(t1, b"1", b"101");
        assert_eq!(h.read(t2, b"1"), s("10"));
        h.write(t1, b"1", b"11");
        h.commit(t1);
        h.e.statement(t2).unwrap();
        let want = if iso == ReadCommitted { "11" } else { "10" };
        assert_eq!(h.read(t2, b"1"), s(want), "{iso:?}");
        h.commit(t2);
    }
}

/// G1c, circular information flow: prevented at every level. Neither sees
/// the other's write; at SERIALIZABLE the two rw-antidependencies form a
/// cycle, so the second committer fails, as in Postgres.
#[test]
fn g1c_circular_information_flow_is_prevented() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        h.write(t1, b"1", b"11");
        h.write(t2, b"2", b"22");
        assert_eq!(h.read(t1, b"2"), s("20"));
        assert_eq!(h.read(t2, b"1"), s("10"));
        h.commit(t1);
        let second = h.try_commit(t2);
        if iso == Serializable {
            assert_eq!(second, Err(TxnError::SerializationFailure));
        } else {
            assert!(second.is_ok(), "{iso:?}");
        }
    }
}

/// OTV, observed transaction vanishes: prevented at every level.
#[test]
fn otv_observed_transaction_vanishes_is_prevented() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        let t3 = h.begin(iso);
        h.write(t1, b"1", b"11");
        h.write(t1, b"2", b"19");
        assert_eq!(h.try_write(t2, b"1", Some(b"12")), Ok(Step::Wait(t1)));
        h.commit(t1);
        h.woken();
        let retried = h.try_write(t2, b"1", Some(b"12"));
        if iso != ReadCommitted {
            assert_eq!(retried, Err(TxnError::SerializationFailure));
            continue;
        }
        assert_eq!(retried, Ok(Step::Done(())));
        assert_eq!(h.read(t3, b"1"), s("11"));
        h.write(t2, b"2", b"18");
        assert_eq!(h.read(t3, b"2"), s("19"), "t3 never sees t2 beside t1");
        h.commit(t2);
        h.e.statement(t3).unwrap();
        assert_eq!((h.read(t3, b"2"), h.read(t3, b"1")), (s("18"), s("12")));
        h.commit(t3);
    }
}

/// PMP, predicate many preceders (read): allowed at READ COMMITTED only.
#[test]
fn pmp_read_predicates() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        let thirties = |h: &mut H, t| {
            h.scan(t)
                .unwrap()
                .done()
                .unwrap()
                .into_iter()
                .filter(|(_, v)| v == "30")
                .count()
        };
        assert_eq!(thirties(&mut h, t1), 0);
        h.write(t2, b"3", b"30");
        h.commit(t2);
        h.e.statement(t1).unwrap();
        let want = if iso == ReadCommitted { 1 } else { 0 };
        assert_eq!(thirties(&mut h, t1), want, "{iso:?}");
        h.commit(t1);
    }
}

/// PMP, write predicates: READ COMMITTED re-checks and skips; RR fails.
#[test]
fn pmp_write_predicates() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        // update test set value = value + 10
        h.write(t1, b"1", b"20");
        h.write(t1, b"2", b"30");
        // delete from test where value = 20: t2 sees key 2 at 20 and locks it
        assert_eq!(h.read(t2, b"2"), s("20"));
        assert_eq!(
            h.lock(t2, b"2", LockMode::Update, WaitPolicy::Block),
            Ok(Step::Wait(t1))
        );
        h.commit(t1);
        let retried = h.lock(t2, b"2", LockMode::Update, WaitPolicy::Block);
        if iso == ReadCommitted {
            assert_eq!(retried, Ok(Step::Done(RowLock::Changed)));
            let latest =
                h.e.read_latest(t2)
                    .unwrap()
                    .get(b"2")
                    .has()
                    .unwrap()
                    .map(<[u8]>::to_vec);
            assert_eq!(
                latest.as_deref(),
                Some(&b"30"[..]),
                "the re-check fails, so the row is not deleted"
            );
            h.commit(t2);
        } else {
            assert_eq!(retried, Err(TxnError::SerializationFailure), "{iso:?}");
        }
    }
}

/// P4, lost update: allowed at READ COMMITTED, prevented above.
#[test]
fn p4_lost_update() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        assert_eq!(h.read(t1, b"1"), s("10"));
        assert_eq!(h.read(t2, b"1"), s("10"));
        h.write(t1, b"1", b"11");
        assert_eq!(h.try_write(t2, b"1", Some(b"11")), Ok(Step::Wait(t1)));
        h.commit(t1);
        let retried = h.try_write(t2, b"1", Some(b"11"));
        if iso == ReadCommitted {
            assert_eq!(retried, Ok(Step::Done(())));
            h.commit(t2);
        } else {
            assert_eq!(retried, Err(TxnError::SerializationFailure), "{iso:?}");
        }
    }
}

/// G-single, read skew: allowed at READ COMMITTED, prevented above.
#[test]
fn g_single_read_skew() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        assert_eq!(h.read(t1, b"1"), s("10"));
        assert_eq!(h.read(t2, b"1"), s("10"));
        assert_eq!(h.read(t2, b"2"), s("20"));
        h.write(t2, b"1", b"12");
        h.write(t2, b"2", b"18");
        h.commit(t2);
        h.e.statement(t1).unwrap();
        let want = if iso == ReadCommitted { "18" } else { "20" };
        assert_eq!(h.read(t1, b"2"), s(want), "{iso:?}");
        h.commit(t1);
    }
}

/// G2-item, write skew: allowed at READ COMMITTED and REPEATABLE READ, prevented at SERIALIZABLE.
#[test]
fn g2_item_write_skew() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        for t in [t1, t2] {
            assert_eq!((h.read(t, b"1"), h.read(t, b"2")), (s("10"), s("20")));
        }
        h.write(t1, b"1", b"11");
        h.write(t2, b"2", b"21");
        h.commit(t1);
        let second = h.try_commit(t2);
        if iso == Serializable {
            assert_eq!(second, Err(TxnError::SerializationFailure));
        } else {
            assert!(second.is_ok(), "{iso:?}");
        }
    }
}

/// G2, anti-dependency cycles over a predicate: prevented only at SERIALIZABLE.
#[test]
fn g2_predicate_anti_dependency_cycles() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        // select * from test where value % 3 = 0: nothing, in both
        for t in [t1, t2] {
            assert_eq!(
                h.scan(t)
                    .unwrap()
                    .done()
                    .unwrap()
                    .iter()
                    .filter(|(_, v)| v.parse::<u32>().unwrap() % 3 == 0)
                    .count(),
                0
            );
        }
        h.write(t1, b"3", b"30");
        h.write(t2, b"4", b"42");
        h.commit(t1);
        let second = h.try_commit(t2);
        if iso == Serializable {
            assert_eq!(second, Err(TxnError::SerializationFailure));
        } else {
            assert!(second.is_ok(), "{iso:?}");
        }
    }
}

/// The read-only rule: a read-only transaction whose snapshot precedes T3's
/// commit is not a T1 of a dangerous structure (Postgres's optimisation).
#[test]
fn read_only_transactions_are_spared_when_t3_committed_after_their_snapshot() {
    let mut h = H::hermitage();
    let t2 = h.begin(Serializable);
    let t3 = h.begin(Serializable);
    let mut opts = pscale_txn::BeginOptions::new(Serializable);
    opts.read_only = true;
    let t1 = h.begin_opts(opts);
    assert_eq!(h.read(t1, b"1"), s("10"));
    assert_eq!(h.read(t2, b"2"), s("20"));
    h.write(t3, b"2", b"21");
    h.commit(t3);
    h.write(t2, b"1", b"11");
    h.commit(t2);
    h.commit(t1);
}

//! What a part in another group refuses, as the transaction's own group would.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use common::run;
use pscale_store::{Ended, Limits, StoreError};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::{BeginOptions, TxnError};
use spanning::{DB, apart, begin, key};

#[test]
fn a_row_too_large_is_refused_in_any_group() {
    run(async {
        let (mut w, leaders) = apart(3);
        let long = vec![1; (1 << 20) + 1];
        let e = Err(StoreError::Txn(TxnError::RowTooLarge));
        for g in [1, 2] {
            let t = begin(&w, leaders[0], ReadCommitted);
            let write = async { t.at(g).await?.write(&key(g, "a"), Some(&long)).await };
            assert_eq!(w.until(write).await, e, "group {g}");
            let t = begin(&w, leaders[0], ReadCommitted);
            let insert = async {
                t.at(g)
                    .await?
                    .insert_unique(&key(g, "a"), &long)
                    .await
                    .map(|_| ())
            };
            assert_eq!(w.until(insert).await, e, "group {g}");
        }
    });
}

#[test]
fn a_read_only_transaction_writes_in_no_group() {
    run(async {
        let (mut w, leaders) = apart(3);
        for g in [1, 2] {
            let opts = BeginOptions {
                spread: Some(DB),
                read_only: true,
                ..BeginOptions::new(ReadCommitted)
            };
            let t = (w.store(leaders[0], 1).begin(opts, Limits::default())).unwrap();
            let write = async { t.at(g).await?.write(&key(g, "a"), Some(b"1")).await };
            let e = w.until(write).await.unwrap_err();
            assert_eq!(e.sqlstate(), "25006", "group {g}");
            assert_eq!(w.until(t.commit()).await, Ok(Ended::RolledBack));
        }
    });
}

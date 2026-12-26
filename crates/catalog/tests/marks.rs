//! What a drop writes down about the rows that it ends (decision OQ-101).

mod session;

use pscale_catalog::key;
use pscale_exec::types::Datum;
use pscale_store::over;
use pscale_txn::Isolation::ReadCommitted;
use session::common::run;
use session::{Session, define, fresh};

/// How many rows a mark says are over: about as many as there were, by which a merge comes sooner.
#[test]
fn a_mark_says_how_many_rows_are_over() {
    run(async {
        for change in ["drop index i", "truncate t", "drop table t"] {
            let (_, db) = fresh().await;
            define(
                &db,
                &[
                    "create table t (a int primary key, b int)",
                    "create index i on t (b)",
                ],
            )
            .await;
            let mut s = Session::new(&db, ReadCommitted);
            for i in 0..2_000 {
                s.insert("t", &[Datum::Int4(i), Datum::Int4(-i)]).await;
            }
            s.commit().await;
            let mut s = Session::new(&db, ReadCommitted);
            let t = s.catalog().await;
            let t = t.find("public", "t").unwrap();
            define(&db, &[change]).await;
            let s = Session::new(&db, ReadCommitted);
            for id in [0, t.indexes[0].id] {
                let mut mark = Vec::new();
                key::begin(&mut mark, db.id(), t.def.id, id);
                let at = s.txn.at(db.home()).await.unwrap();
                let value = at.read_latest(&mark, |v| v.map(<[u8]>::to_vec)).await;
                let value = value.unwrap();
                assert_eq!(value.is_none(), change == "drop index i" && id == 0);
                let Some(value) = value else { continue };
                assert_eq!(over::is_gone(&value), change == "drop table t");
                let rows = u32::from_le_bytes(value[4..8].try_into().unwrap());
                assert!((1_000..4_000).contains(&rows), "{change}, {id}: {rows}");
            }
        }
    });
}

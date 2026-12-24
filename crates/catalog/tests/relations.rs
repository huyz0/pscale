//! Tables, keys and indexes by name and by number.

mod session;

use pscale_txn::Isolation::ReadCommitted;
use session::common::run;
use session::{Session, define, fresh};

#[test]
fn a_table_its_key_and_its_indexes_are_found_both_ways() {
    run(async {
        let (_, db) = fresh().await;
        let t = "create table t (a int primary key, b int unique, c int)";
        let all = [t, "create table u (a int)", "create index on t (c, b)"];
        define(&db, &all).await;
        let mut s = Session::new(&db, ReadCommitted);
        let c = s.catalog().await;
        let mut ids = Vec::new();
        for name in ["t", "t_pkey", "t_b_key", "t_c_b_idx", "u"] {
            let id = c.relation("public", name).unwrap();
            assert_eq!(c.relation_name(id), Some(("public", name)));
            assert_eq!(c.relation("pg_catalog", name), None);
            ids.push(id);
        }
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 5);
        assert_eq!(
            (c.relation("public", "no"), c.relation_name(1)),
            (None, None)
        );
        s.ddl("drop table t").await.unwrap();
        let now = s.catalog().await;
        assert_eq!(now.relation("public", "t_c_b_idx"), None);
        assert!(c.relation("public", "t_c_b_idx").is_some());
    });
}

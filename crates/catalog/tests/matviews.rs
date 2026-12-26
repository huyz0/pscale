//! Materialized views as the catalog keeps them.

mod session;

use std::sync::Arc;

use pscale_catalog::{Database, Snapshot};
use pscale_sql::Catalog;
use session::common::run;
use session::{define, fresh};

fn made(c: &Snapshot, name: &str) -> (String, bool, Vec<String>) {
    let t = c.table("public", name).expect(name);
    let made = t.made.as_ref().expect(name);
    let columns = made.view.columns.iter().map(|c| c.name.to_string());
    (made.view.query.clone(), made.filled, columns.collect())
}

/// Its query, whether it is filled and under which number its rows are.
#[test]
fn a_materialized_view_is_there_after_a_restart() {
    run(async {
        let (store, db) = fresh().await;
        define(
            &db,
            &[
                "create table t (a int primary key, b int)",
                "create materialized view m (x) as select a, b from t",
                "create materialized view e as select x from m with no data",
                "create unique index m_x on m (x)",
                "create view v as select * from m",
                "create table c as select a from t",
                "alter table t rename to other",
                "refresh materialized view m",
            ],
        )
        .await;
        let old = db.last_committed().await.unwrap();
        let again = Arc::new(Database::open(store.clone(), db.id()).await.unwrap());
        let c = again.last_committed().await.unwrap();
        let columns = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        let m = made(&c, "m");
        assert_eq!(m, ("select a, b from t".into(), true, columns(&["x", "b"])));
        let e = made(&c, "e");
        assert_eq!(e, ("select x from m".into(), false, columns(&["x"])));
        for name in ["m", "e", "c", "other"] {
            let of = |c: &Snapshot| c.find("public", name).unwrap().clone();
            assert_eq!(of(&c).def, of(&old).def, "{name}");
            assert_eq!(of(&c).rows, of(&old).rows, "{name}");
        }
        assert!(c.table("public", "c").unwrap().made.is_none());
        // What goes takes its query along, and nothing of it is in the way of another.
        define(
            &again,
            &[
                "drop materialized view m cascade",
                "create materialized view m as select 1 as one",
            ],
        )
        .await;
        let third = Database::open(store.clone(), db.id()).await.unwrap();
        let c = third.last_committed().await.unwrap();
        assert_eq!(
            made(&c, "m"),
            ("select 1 as one".into(), true, columns(&["one"]))
        );
        assert!(c.table("public", "e").is_none() && c.view("public", "v").is_none());
    });
}

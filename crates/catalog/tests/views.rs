//! Views as the catalog keeps them: what they need stays, whoever else changes it and whichever node
//! reads it.

mod session;

use std::sync::Arc;
use std::time::Duration;

use pscale_catalog::{Database, Snapshot};
use pscale_sql::Catalog;
use pscale_txn::Isolation::ReadCommitted;
use session::common::run;
use session::{Session, code, define, fresh};

const TABLES: [&str; 2] = [
    "create table t (a int primary key, b int, c int)",
    "create table u (a int)",
];

fn columns(c: &Snapshot, view: &str) -> Vec<String> {
    let v = c.view("public", view).expect(view);
    v.columns.iter().map(|c| c.name.to_string()).collect()
}

/// Runs `sql` in a transaction of its own.
async fn alone(db: &Arc<Database>, sql: &str) -> Result<(), (String, String)> {
    let mut s = Session::new(db, ReadCommitted);
    let done = s.ddl(sql).await;
    if done.is_ok() {
        s.commit().await;
        return Ok(());
    }
    Err(code(done))
}

#[test]
fn a_view_is_there_after_a_restart_and_its_number_is_its_own() {
    run(async {
        let (store, db) = fresh().await;
        define(&db, &TABLES).await;
        define(
            &db,
            &[
                "create view v (x, y) with (security_barrier) as select a, b from t",
                "create view w as select * from v, public.u",
                "alter table t rename to other",
                "alter table other rename column b to z",
            ],
        )
        .await;
        let old = db.last_committed().await.unwrap();
        let again = Arc::new(Database::open(store.clone(), db.id()).await.unwrap());
        let c = again.last_committed().await.unwrap();
        let all = |c: &Snapshot| c.views().map(|v| (**v).clone()).collect::<Vec<_>>();
        assert_eq!(all(&c), all(&old));
        assert_eq!(columns(&c, "v"), ["x", "y"]);
        assert_eq!(columns(&c, "w"), ["x", "y", "a"]);
        let v = c.view("public", "v").unwrap();
        assert_eq!(v.options.barrier, Some(true));
        let was = &v.stood_for[0];
        assert_eq!((&*was.name, was.columns.len()), ("t", 3));
        assert_eq!(c.relation_name(was.id), Some(("public", "other")));
        // The last number taken is the second view's: a table made now has another.
        let w = c.view("public", "w").unwrap().id;
        define(&again, &["create table n (a int)"]).await;
        let c = again.last_committed().await.unwrap();
        assert!(c.find("public", "n").unwrap().def.id > w);
        // Nor is one given again that a dropped view had.
        define(&again, &["drop table n", "drop view w"]).await;
        let third = Arc::new(Database::open(store.clone(), db.id()).await.unwrap());
        define(&third, &["create view w as select 1 as one"]).await;
        let c = third.last_committed().await.unwrap();
        assert!(c.view("public", "w").unwrap().id > w + 1);
        assert_eq!(columns(&c, "w"), ["one"]);
    });
}

/// Nothing of a view is left when it goes, nor of what one was that is replaced.
#[test]
fn a_view_that_is_replaced_or_dropped_needs_nothing() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &TABLES).await;
        define(&db, &["create view v as select a, b from t where c > 0"]).await;
        let e = alone(&db, "alter table t drop column c").await.unwrap_err();
        assert_eq!(e.0, "2BP01");
        define(
            &db,
            &[
                "create or replace view v as select a, a as b from u",
                "alter table t drop column c",
                "drop table t",
            ],
        )
        .await;
        let e = alone(&db, "drop table u").await.unwrap_err();
        assert_eq!(
            e.1,
            "cannot drop table u because other objects depend on it"
        );
        define(&db, &["drop view v", "drop table u"]).await;
        assert_eq!(db.last_committed().await.unwrap().views().len(), 0);
        // One that names itself goes all the same.
        define(
            &db,
            &[
                "create view v as select 1 as a",
                "create or replace view v as select a from v",
                "create view w as select 1 as x",
                "drop view v",
            ],
        )
        .await;
        let c = db.last_committed().await.unwrap();
        assert_eq!(c.views().len(), 1);
        assert!(c.relation("public", "v").is_none());
    });
}

/// `CREATE VIEW` holds its tables: who wants to change one waits, and then finds the view.
#[test]
fn a_table_is_not_changed_while_a_view_of_it_is_made() {
    run(async {
        for (change, refused) in [
            ("drop table t", true),
            ("alter table t drop column b", true),
            ("alter table t alter b type text", true),
            ("alter table t drop constraint t_pkey", true),
            ("alter table t rename to n", false),
            ("alter table t drop column c", false),
        ] {
            let (_, db) = fresh().await;
            define(&db, &TABLES).await;
            let mut s = Session::new(&db, ReadCommitted);
            s.ddl("create view v as select a, b from t group by a")
                .await
                .unwrap();
            let other = Arc::clone(&db);
            let changing = tokio::spawn(async move { alone(&other, change).await });
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(!changing.is_finished(), "{change}");
            s.commit().await;
            let done = changing.await.unwrap();
            assert_eq!(done.is_err(), refused, "{change}: {done:?}");
            let c = db.last_committed().await.unwrap();
            assert_eq!(columns(&c, "v"), ["a", "b"]);
        }
    });
}

/// A view that somebody drops with its table takes along those made over it meanwhile.
#[test]
fn a_cascade_reaches_a_view_that_was_just_made() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &TABLES).await;
        define(&db, &["create view v as select a from t"]).await;
        let mut s = Session::new(&db, ReadCommitted);
        s.ddl("create view w as select a from v").await.unwrap();
        let other = Arc::clone(&db);
        let dropping = tokio::spawn(async move { alone(&other, "drop table t cascade").await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!dropping.is_finished());
        s.commit().await;
        dropping.await.unwrap().unwrap();
        let c = db.last_committed().await.unwrap();
        assert_eq!((c.views().len(), c.tables().len()), (0, 1));
        // The names are free.
        define(
            &db,
            &["create view w as select a from u", "create table v (a int)"],
        )
        .await;
    });
}

/// Views are read 256 deep at most, but those that exist may be joined to longer chains.
#[test]
fn a_long_chain_of_views_is_dropped_on_a_small_stack() {
    const CHAINS: usize = 60;
    const LONG: usize = 5;
    let dropped = || {
        run(async {
            let (_, db) = fresh().await;
            define(&db, &TABLES).await;
            let mut s = Session::new(&db, ReadCommitted);
            for chain in 0..CHAINS {
                for at in 0..LONG {
                    let of = match at {
                        0 => "t".to_string(),
                        _ => format!("v{chain}_{}", at - 1),
                    };
                    let sql = format!("create view v{chain}_{at} as select a from {of}");
                    s.ddl(&sql).await.unwrap();
                }
            }
            for chain in 1..CHAINS {
                let (next, top) = (chain - 1, LONG - 1);
                let sql =
                    format!("create or replace view v{next}_0 as select a from v{chain}_{top}");
                s.ddl(&sql).await.unwrap();
            }
            s.commit().await;
            alone(&db, "drop table t cascade").await.unwrap();
            let c = db.last_committed().await.unwrap();
            assert_eq!(c.views().len(), 0);
        });
    };
    let thread = std::thread::Builder::new().stack_size(4 << 20);
    thread.spawn(dropped).unwrap().join().unwrap();
}

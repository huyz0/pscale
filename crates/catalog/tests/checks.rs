//! `CHECK` constraints in the stored catalog.

mod session;

use std::sync::Arc;

use pscale_catalog::Database;
use pscale_txn::Isolation::ReadCommitted;
use session::common::run;
use session::{Session, define, fresh, through};

/// How many rows the stored table of checks has.
async fn stored_checks(db: &Arc<Database>) -> usize {
    let mut s = Session::new(db, ReadCommitted);
    s.catalog().await;
    through(&s, 10, 0, db.home()).await.len()
}

#[test]
fn checks_are_kept_in_the_order_of_their_names_until_the_table_goes() {
    run(async {
        let (store, db) = fresh().await;
        define(
            &db,
            &[
                "create table t (a int primary key, b int unique, constraint z check (a > 0),
               constraint \"A\" check (b > 0) no inherit, constraint m check (a < b))",
            ],
        )
        .await;
        assert_eq!(stored_checks(&db).await, 3);
        // A new handle has read nothing yet.
        let again = Arc::new(Database::open(store.clone(), db.id()).await.unwrap());
        let mut s = Session::new(&again, ReadCommitted);
        let c = s.catalog().await;
        let t = c.find("public", "t").unwrap();
        let of = |c: &pscale_sql::CheckDef| (c.name.clone(), c.expr.clone(), c.no_inherit);
        assert_eq!(
            t.def.checks.iter().map(of).collect::<Vec<_>>(),
            [
                ("A".into(), "b > 0".into(), true),
                ("m".into(), "a < b".into(), false),
                ("z".into(), "a > 0".into(), false),
            ]
        );
        assert!(t.def.checks.iter().all(|c| c.valid));
        assert_eq!(Vec::from_iter(&t.unique_constraints), ["t_b_key"]);
        // The next object's id is above those of the checks.
        let newest = t.def.checks.iter().map(|c| c.id).max().unwrap();
        define(&again, &["create table u (a int)"]).await;
        let mut s = Session::new(&again, ReadCommitted);
        let c = s.catalog().await;
        assert!(c.find("public", "u").unwrap().def.id > newest);
        define(&again, &["drop table t", "drop table u"]).await;
        assert_eq!(stored_checks(&again).await, 0);
    });
}

#[test]
fn a_name_made_up_is_new_in_the_schema() {
    run(async {
        let (_, db) = fresh().await;
        define(
            &db,
            &[
                "create table a (x int, constraint t_x_check check (x > 0), constraint t_check check (x > 1))",
                "create table b (x int primary key, constraint t_x_check1 check (x > 0))",
                "create table t (x int check (x > 0), y int, check (x > y), check (true))",
            ],
        )
        .await;
        let mut s = Session::new(&db, ReadCommitted);
        let c = s.catalog().await;
        let t = c.find("public", "t").unwrap();
        let names: Vec<&str> = t.def.checks.iter().map(|c| &*c.name).collect();
        // As Postgres 17 makes them up.
        assert_eq!(names, ["t_check1", "t_check2", "t_x_check2"]);
    });
}

/// To make up a name, a definition reads the catalog in parts, while others change it.
#[test]
fn others_definitions_do_not_disturb_one_that_makes_up_a_name() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let (_, db) = fresh().await;
        for i in 0..100 {
            define(
                &db,
                &[&format!("create table base{i} (a int, b int unique)")],
            )
            .await;
        }
        let makers = (0..3).map(|w| {
            let db = Arc::clone(&db);
            tokio::spawn(async move {
                for i in 0..60 {
                    let made = format!("create table w{w}_{i} (a int check (a > 0), b int)");
                    define(&db, &[&made, &format!("drop table w{w}_{i}")]).await;
                }
            })
        });
        for m in Vec::from_iter(makers) {
            m.await.unwrap();
        }
    });
}

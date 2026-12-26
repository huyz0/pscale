//! What is in the store of schemas and of what is moved between them, after a restart too, and who waits
//! for whom.

mod session;

use std::sync::Arc;

use pscale_catalog::{Database, Schema};
use pscale_txn::Isolation::ReadCommitted;
use session::common::{poll_pinned, run};
use session::{Session, code, define, fresh, through};

/// The system tables of names, schemas and comments.
const RELATIONS: u32 = 1;
const SCHEMAS: u32 = 20;
const COMMENTS: u32 = 19;
/// The first schema.
const PUBLIC: Schema = Schema {
    id: 2200,
    owner: 6171,
    open: true,
};

async fn schemas(db: &Arc<Database>) -> Vec<(String, Schema)> {
    let mut s = Session::new(db, ReadCommitted);
    let seen = s.catalog().await;
    let all = seen.schemas().map(|(name, s)| (name.to_string(), s));
    all.collect()
}

/// How many rows a system table has.
async fn stored(db: &Arc<Database>, table: u32) -> usize {
    let s = Session::new(db, ReadCommitted);
    through(&s, table, 0, db.home()).await.len()
}

#[test]
fn schemas_are_there_after_a_restart_and_no_number_is_used_twice() {
    run(async {
        let (store, db) = fresh().await;
        assert_eq!(schemas(&db).await, [("public".to_string(), PUBLIC)]);
        assert_eq!(stored(&db, SCHEMAS).await, 0);
        define(&db, &["create schema a", "create schema b"]).await;
        let all = schemas(&db).await;
        let numbers: Vec<u32> = all.iter().map(|(_, s)| s.id).collect();
        assert_eq!(all.len(), 3);
        assert!(numbers[0] < numbers[1] && numbers[0] > PUBLIC.id);
        assert!(all[..2].iter().all(|(_, s)| s.owner == 10 && !s.open));

        let db = Arc::new(Database::open(store.clone(), db.id()).await.unwrap());
        assert_eq!(schemas(&db).await, all);
        define(&db, &["create schema c"]).await;
        let c = schemas(&db).await[2].1.id;
        assert!(c > numbers[1], "{c}");
        // Nor that of one that is gone.
        define(&db, &["drop schema c"]).await;
        let db = Arc::new(Database::open(store, db.id()).await.unwrap());
        define(&db, &["create schema c"]).await;
        assert!(schemas(&db).await[2].1.id > c);
        define(&db, &["drop schema a, b, c"]).await;
        assert_eq!(stored(&db, SCHEMAS).await, 0);
    });
}

#[test]
fn the_first_schema_goes_and_comes() {
    run(async {
        let (store, db) = fresh().await;
        define(&db, &["comment on schema public is 'mine'"]).await;
        define(&db, &["alter schema public rename to old"]).await;
        let all = schemas(&db).await;
        // Its number stays its own, by which what extensions have is in it.
        assert_eq!(all, [("old".to_string(), PUBLIC)]);
        let mut s = Session::new(&db, ReadCommitted);
        let seen = s.catalog().await;
        assert_eq!(seen.comment(2615, PUBLIC.id, 0), Some(Some("mine")));
        assert!(!seen.has_schema("public") && seen.has_schema("pg_catalog"));
        assert_eq!(seen.schema_name(PUBLIC.id), Some("old"));

        let db = Arc::new(Database::open(store.clone(), db.id()).await.unwrap());
        assert_eq!(schemas(&db).await, all);
        // One that is made beside it has another.
        define(&db, &["create schema public"]).await;
        let other = schemas(&db).await[1].1;
        assert!(other.id > PUBLIC.id && !other.open);
        let db = Arc::new(Database::open(store.clone(), db.id()).await.unwrap());
        assert_eq!(schemas(&db).await[1].1, other);
        define(&db, &["drop schema public"]).await;
        assert_eq!(schemas(&db).await, all);
        define(&db, &["alter schema old rename to public"]).await;
        assert_eq!(schemas(&db).await, [("public".to_string(), PUBLIC)]);
        let seen = Session::new(&db, ReadCommitted).catalog().await;
        assert_eq!(seen.comment(2615, PUBLIC.id, 0), Some(Some("mine")));

        define(&db, &["drop schema public"]).await;
        let db = Arc::new(Database::open(store, db.id()).await.unwrap());
        assert_eq!(schemas(&db).await, []);
        let mut s = Session::new(&db, ReadCommitted);
        let e = code(s.ddl("create table t (a int)").await);
        assert_eq!(e.0, "3F000");
        assert_eq!(e.1, "no schema has been selected to create in");
        define(&db, &["create schema public"]).await;
        let own = Schema {
            owner: 10,
            open: false,
            ..PUBLIC
        };
        assert_eq!(schemas(&db).await, [("public".to_string(), own)]);
        define(&db, &["alter schema public owner to pg_monitor"]).await;
        assert_eq!(schemas(&db).await[0].1.owner, 3373);
    });
}

#[test]
fn what_is_moved_is_all_there_under_its_new_name_alone() {
    run(async {
        let (store, db) = fresh().await;
        define(&db, &["create schema a", "create schema b"]).await;
        define(
            &db,
            &[
                "create table a.t (id serial primary key, b int unique, c int)",
                "create index i on a.t (c)",
                "create view a.v as select b from a.t",
                "create sequence a.s",
                "comment on schema a is 'kept'",
            ],
        )
        .await;
        let (names, before) = (stored(&db, RELATIONS).await, schemas(&db).await);
        define(&db, &["alter schema a rename to c"]).await;
        let look = |of: &'static str| {
            let db = db.clone();
            async move {
                let mut s = Session::new(&db, ReadCommitted);
                let seen = s.catalog().await;
                let all = ["t", "t_pkey", "t_b_key", "i", "v", "s", "t_id_seq"];
                all.map(|n| seen.relation(of, n))
            }
        };
        assert_eq!(look("a").await, [None; 7]);
        let there = look("c").await;
        assert!(there.iter().all(Option::is_some), "{there:?}");
        assert_eq!(stored(&db, RELATIONS).await, names);
        assert_eq!(schemas(&db).await[1].1, before[0].1);
        assert_eq!(stored(&db, COMMENTS).await, 1);

        // One by one: the table takes its indexes and its sequence along.
        define(&db, &["alter table c.t set schema b"]).await;
        assert_eq!(look("b").await[..4], there[..4]);
        assert_eq!(look("b").await[6], there[6]);
        assert_eq!(look("c").await[..4], [None; 4]);
        define(&db, &["alter view c.v set schema b"]).await;
        define(&db, &["alter sequence c.s set schema b"]).await;
        assert_eq!(look("b").await, there);
        assert_eq!(stored(&db, RELATIONS).await, names);
        define(&db, &["drop schema c"]).await;
        assert_eq!(stored(&db, COMMENTS).await, 0);

        let reopened = Arc::new(Database::open(store, db.id()).await.unwrap());
        let mut s = Session::new(&reopened, ReadCommitted);
        let seen = s.catalog().await;
        assert_eq!(seen.find("b", "t").unwrap().def.schema, "b");
        assert_eq!(seen.relation("b", "v"), there[4]);
        drop(s);
        define(&reopened, &["drop schema b cascade"]).await;
        assert_eq!(stored(&reopened, RELATIONS).await, 0);
    });
}

#[test]
fn a_schema_that_is_dropped_waits_for_who_makes_something_in_it() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create schema a"]).await;
        let mut one = Session::new(&db, ReadCommitted);
        one.ddl("create table a.t (a int)").await.unwrap();
        let mut two = Session::new(&db, ReadCommitted);
        let mut dropped = Box::pin(two.ddl("drop schema a"));
        assert!(poll_pinned(dropped.as_mut()).is_none());
        one.commit().await;
        let (state, message) = code(dropped.await);
        assert_eq!(state, "2BP01");
        assert_eq!(
            message,
            "cannot drop schema a because other objects depend on it"
        );

        // And who makes two of one name.
        let mut one = Session::new(&db, ReadCommitted);
        one.ddl("create schema b").await.unwrap();
        let mut two = Session::new(&db, ReadCommitted);
        let mut made = Box::pin(two.ddl("create schema b"));
        assert!(poll_pinned(made.as_mut()).is_none());
        one.commit().await;
        let e = code(made.await);
        assert_eq!((&*e.0, &*e.1), ("42P06", "schema \"b\" already exists"));
    });
}

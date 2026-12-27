//! Databases of a node that define the same have one copy of it.

mod session;

use std::sync::Arc;

use pscale_catalog::{Database, Directory, Shared, Snapshot, Table};
use pscale_exec::types::Datum;
use pscale_sql::{Catalog, TableDef};
use pscale_store::Store;
use pscale_txn::Isolation::ReadCommitted;
use session::common::{Disk, open, run};
use session::{Session, define};

async fn databases(store: &Store, names: &[&str], shared: &Shared) -> Vec<Arc<Database>> {
    let dir = Directory::open(store.clone()).await.unwrap();
    let mut all = Vec::new();
    for name in names {
        let id = dir.create(name, false, |_| 1).await.unwrap().id;
        let db = Database::open(store.clone(), id).await.unwrap();
        all.push(Arc::new(db.sharing(shared)));
    }
    all
}

/// All that a catalog says, but for its version.
fn said(s: &Snapshot) -> String {
    let tables: Vec<_> = s.tables().collect();
    let sequences: Vec<_> = s.sequences().collect();
    let (views, schemas): (Vec<_>, Vec<_>) = (s.views().collect(), s.schemas().collect());
    let needs: Vec<_> = s.queries().map(|v| s.view_needs(v.id)).collect();
    let names: Vec<_> = tables
        .iter()
        .map(|t| s.relation(&t.def.schema, &t.def.name))
        .collect();
    format!("{tables:?} {sequences:?} {views:?} {schemas:?} {needs:?} {names:?}")
}

const SCHEMA: [&str; 4] = [
    "create table a (id bigserial primary key, name text not null default 'x', n int check (n > 0))",
    "create table b (id int primary key, a bigint references a, n int unique)",
    "create index b_n on b (a, n)",
    "create view v as select a.name, b.n from a join b on b.a = a.id",
];

/// How many of the tables of `a` are the very ones of `b`.
fn common(a: &Snapshot, b: &Snapshot) -> usize {
    a.tables()
        .filter(|t| b.by_id(t.def.id).is_some_and(|o| Arc::ptr_eq(t, o)))
        .count()
}

/// AC-800.
#[test]
fn equal_schemas_are_one_and_a_change_parts_only_what_it_changes() {
    run(async {
        let (store, shared) = (open(&Disk::default()), Shared::default());
        let all = databases(&store, &["x", "y"], &shared).await;
        for db in &all {
            define(db, &SCHEMA).await;
        }
        let now = async |n: usize| all[n].last_committed().await.unwrap();
        let (x, y) = (now(0).await, now(1).await);
        assert_eq!((common(&x, &y), x.tables().len()), (2, 2));
        assert!(Arc::ptr_eq(x.schema_set(), y.schema_set()));
        assert!(Arc::ptr_eq(
            x.views().next().unwrap(),
            y.views().next().unwrap()
        ));
        assert!(Arc::ptr_eq(
            x.sequences().next().unwrap(),
            y.sequences().next().unwrap()
        ));
        shared.sweep();
        assert_eq!(shared.len(), (2, 1));

        // A migration of one, and then of the other.
        let change = ["alter table a add column more int default 7"];
        drop(x);
        define(&all[0], &change).await;
        let x = now(0).await;
        assert_eq!(common(&x, &y), 1);
        assert_eq!(y.find("public", "a").unwrap().def.columns.len(), 3);
        drop(y);
        define(&all[1], &change).await;
        let y = now(1).await;
        assert_eq!(common(&x, &y), 2);
        shared.sweep();
        // One more of what rows of before lack, without that.
        assert_eq!(shared.len(), (3, 2), "the old ones are gone");

        // One of its own changes no other table, and a comment nothing.
        define(&all[1], &["comment on table a is 'mine'"]).await;
        drop(y);
        let y = now(1).await;
        assert_eq!(common(&x, &y), 2);
        drop(y);
        define(&all[1], &["alter table b add column own text"]).await;
        let y = now(1).await;
        assert_eq!(common(&x, &y), 1);
        shared.sweep();
        assert_eq!(shared.len(), (5, 4));

        // AC-802.
        drop((x, y, all));
        shared.sweep();
        assert!(shared.is_empty());
    });
}

/// AC-803: wherever a migration fails, once it has run again its definitions are those of a database where it did not.
#[test]
fn a_migration_that_failed_and_ran_again_gives_the_same() {
    run(async {
        let (store, shared) = (open(&Disk::default()), Shared::default());
        let names = ["x", "0", "1", "2", "3", "4"];
        let all = databases(&store, &names, &shared).await;
        for (n, db) in all.iter().enumerate() {
            define(db, &["create table before (a serial)"]).await;
            if n > 0 {
                let mut s = Session::new(db, ReadCommitted);
                for sql in &SCHEMA[..n - 1] {
                    s.ddl(sql).await.unwrap();
                }
                s.ddl("alter table before add primary key (a), add check (a > 0)")
                    .await
                    .unwrap();
                s.ddl("create table before (a int)").await.unwrap_err();
                // Half of them are gone without a word.
                if n % 2 == 0 {
                    s.undo();
                }
            }
            define(db, &SCHEMA).await;
        }
        shared.sweep();
        assert_eq!(shared.len(), (3, 1));
    });
}

/// AC-803, AC-811: likewise if a transaction takes ids and numbers for what is written anew, whichever comes first, and
/// whether it stays or not.
#[test]
fn ids_come_back_from_who_took_numbers_too() {
    const ANEW: &str = "alter table t alter a type bigint";
    const MORE: &str = "create table more (a int unique)";
    const BACK: &str = "alter table t alter a type int";
    run(async {
        for order in [[ANEW, MORE], [MORE, ANEW]] {
            for ends in [false, true] {
                let (store, shared) = (open(&Disk::default()), Shared::default());
                let all = databases(&store, &["x", "y"], &shared).await;
                for (n, db) in all.iter().enumerate() {
                    define(db, &["create table t (a int, b int unique)"]).await;
                    let mut s = Session::new(db, ReadCommitted);
                    let first = if n == 0 { [MORE, ANEW] } else { order };
                    for sql in first {
                        s.ddl(sql).await.unwrap();
                    }
                    if ends {
                        s.commit().await;
                        define(db, &["drop table more", BACK]).await;
                    } else {
                        s.undo();
                    }
                    if n == 1 {
                        // It fails, and is run again.
                        let mut s = Session::new(db, ReadCommitted);
                        for sql in order {
                            s.ddl(sql).await.unwrap();
                        }
                        s.undo();
                    }
                    define(db, &["create table last (a serial unique)"]).await;
                    define(db, &[ANEW]).await;
                }
                let of = async |db: &Database| -> Vec<_> {
                    let all = db.last_committed().await.unwrap();
                    all.tables().map(|t| (t.def.id, t.def.heap)).collect()
                };
                assert_eq!(of(&all[0]).await, of(&all[1]).await, "{order:?} {ends}");
            }
        }
    });
}

/// AC-803: what an application makes `IF NOT EXISTS` whenever it starts takes ids once.
#[test]
fn what_is_there_already_takes_no_id() {
    run(async {
        let (store, shared) = (open(&Disk::default()), Shared::default());
        let all = databases(&store, &["x", "y"], &shared).await;
        let starts = [
            "create table if not exists t (a int primary key, b serial)",
            "create index if not exists i on t (b)",
            "create sequence if not exists s",
            "create table if not exists p (a int) partition by hash (a)",
            "create table if not exists p1 partition of p for values with (modulus 1, remainder 0)",
        ];
        for (n, db) in all.iter().enumerate() {
            for _ in 0..=n {
                define(db, &starts).await;
            }
            define(db, &["create table last (a int unique)"]).await;
            assert_eq!(db.last_committed().await.unwrap().tables().count(), 4);
        }
        shared.sweep();
        assert_eq!(shared.len().1, 1);
    });
}

/// AC-801: tables that differ in one thing alone. All have the same ids.
#[test]
fn what_differs_in_one_thing_is_not_taken_for_the_same() {
    let tables = [
        "create table t (a int, b int)",
        "create table t (a int, b bigint)",
        "create table t (a int, c int)",
        "create table t (a int, b int not null)",
        "create table t (a int, b int default 1)",
        "create table t (a int, b int default 2)",
        "create table u (a int, b int)",
        "create table t (a int, b int primary key)",
        "create table t (a int primary key, b int)",
        "create table t (a int, b int, constraint k primary key (b))",
        "create table t (a int, b int unique)",
        "create table t (a int, b int, constraint k unique (b))",
        "create table t (a int, b int check (b > 0))",
        "create table t (a int, b int check (b > 1))",
        "create table t (a int, b int, constraint k check (b > 1))",
        "create table t (a int, b int, constraint k check (b > 1) no inherit)",
        "create table t (a int, b serial)",
        "create table t (a int, b int generated always as identity)",
        "create table t (a int, b int generated by default as identity)",
        "create table t (a int, b int generated by default as identity (increment 2))",
        "create table t (a int, b varchar(5))",
        "create table t (a int, b varchar(6))",
        "create table t (a int primary key, b int references t)",
        "create table t (a int primary key, b int references t on delete cascade)",
        "create table t (a int primary key, b int references t on update cascade)",
        "create table t (a int primary key, b int references t deferrable)",
        "create table t (a int primary key, b int references t deferrable initially deferred)",
        "create table t (a int primary key, b int references t match full)",
        "create table t (a int, b int) partition by hash (a)",
        "create table t (a int, b int) partition by hash (b)",
        "create view t as select 1 as a",
        "create view t as select 2 as a",
        "create view t with (security_barrier) as select 2 as a",
        "create sequence t",
        "create sequence t cache 2",
        "create sequence t minvalue 0",
        "create sequence t cycle",
        "create schema t",
        "create schema u",
    ];
    let then = [
        "",
        "create index i on t (a)",
        "create index i on t (b)",
        "create index j on t (a)",
        "create unique index i on t (a)",
        "alter table t add column d int",
        "alter table t add column d int default 7",
        "alter table t drop column b",
    ];
    run(async {
        let (store, shared) = (open(&Disk::default()), Shared::default());
        let both = tables.iter().map(|t| vec![*t]);
        let more = then.iter().skip(1).map(|c| vec![tables[0], *c]);
        let all: Vec<Vec<&str>> = both.chain(more).collect();
        let names: Vec<String> = (0..all.len()).map(|n| format!("d{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let dbs = databases(&store, &names, &shared).await;
        let mut kept: Vec<Arc<Snapshot>> = Vec::new();
        for (db, sql) in dbs.iter().zip(&all) {
            define(db, sql).await;
            let seen = db.last_committed().await.unwrap();
            let own = Database::open(store.clone(), db.id()).await.unwrap();
            let own = own.last_committed().await.unwrap();
            assert_eq!(said(&seen), said(&own), "{sql:?}");
            for (other, of) in kept.iter().zip(&all) {
                assert_ne!(said(&seen), said(other), "{sql:?} and {of:?}");
            }
            kept.push(seen);
        }
        // No two make plans from the same.
        for (n, one) in kept.iter().enumerate() {
            for other in &kept[..n] {
                assert!(!is_planned_alike(one, other), "{:?}", all[n]);
            }
        }
        shared.sweep();
        // Two have a column that rows of before lack.
        assert_eq!(shared.len().1, all.len() + 2);
    });
}

/// Whether two have one set of plans.
fn is_planned_alike(a: &Snapshot, b: &Snapshot) -> bool {
    Arc::ptr_eq(a.plans().unwrap(), b.plans().unwrap())
}

/// All that plans are made from.
fn planned(s: &Snapshot) -> Vec<Arc<TableDef>> {
    let one = |t: &Arc<Table>| {
        let def = s.table_by_id(t.def.id).unwrap();
        assert!(Arc::ptr_eq(&def, &s.table("public", &def.name).unwrap()));
        def
    };
    s.tables().map(one).collect()
}

/// AC-811: what each database has of its own after such a change parts it from no other: the same is planned
/// from, and what is made later has the same ids.
#[test]
fn where_things_lie_and_what_rows_lack_parts_no_plans() {
    const TABLES: [&str; 6] = [
        "create table t (id bigserial primary key, n int unique, v text, near vector(2))",
        "create index t_near on t using hnsw (near vector_l2_ops)",
        "create table bare (a int)",
        "create index t_v on t (v)",
        "create table u (id int primary key, t bigint references t)",
        "create materialized view m as select id, v from t",
    ];
    let changes: [&[&str]; 7] = [
        &["truncate bare"],
        &["truncate t cascade"],
        &["truncate t restart identity cascade"],
        &["alter table t add column at timestamptz default now()"],
        &["alter table t alter n type bigint"],
        &["alter sequence t_id_seq restart"],
        &["truncate t, u", "truncate t restart identity cascade"],
    ];
    run(async {
        for change in changes {
            let (store, shared) = (open(&Disk::default()), Shared::default());
            let all = databases(&store, &["x", "y", "z"], &shared).await;
            for (n, db) in all.iter().enumerate() {
                define(db, &TABLES).await;
                let mut s = Session::new(db, ReadCommitted);
                // Those of the last are few, so that a `TRUNCATE` deletes them where they are.
                for i in 0..[700, 600, 3][n] {
                    let row = [
                        Datum::Int8(i),
                        Datum::Int4(i as i32),
                        Datum::Text("v".into()),
                        Datum::Null,
                    ];
                    s.insert("t", &row).await;
                }
                // It has a row id, and no index.
                for i in 0..[1_100, 1_100, 3][n] {
                    s.insert("bare", &[Datum::Int4(1), Datum::Int8(i)]).await;
                }
                s.commit().await;
            }
            // A change more in one, which takes no id.
            define(&all[1], &["truncate t cascade"]).await;
            let mut s = Session::new(&all[1], ReadCommitted);
            for i in 0..600 {
                let row = [
                    Datum::Int8(i),
                    Datum::Int4(i as i32),
                    Datum::Text("v".into()),
                    Datum::Null,
                ];
                s.insert("t", &row).await;
            }
            s.commit().await;
            // What leaves the definitions as they are may be done in some of them alone.
            let is_all = change[0].starts_with("alter table");
            for db in &all[..if is_all { 3 } else { 2 }] {
                define(db, change).await;
            }
            let last = ["create table last (a serial primary key, b int unique)"];
            for db in &all {
                define(db, &last).await;
            }
            let mut seen = Vec::new();
            for db in &all {
                seen.push(db.last_committed().await.unwrap());
                let own = Database::open(store.clone(), db.id()).await.unwrap();
                let own = own.last_committed().await.unwrap();
                assert_eq!(said(seen.last().unwrap()), said(&own), "{change:?}");
            }
            assert_ne!(said(&seen[0]), said(&seen[1]), "{change:?}");
            for other in &seen[1..] {
                assert!(is_planned_alike(&seen[0], other), "{change:?}");
                let both = planned(&seen[0]).into_iter().zip(planned(other));
                for (a, b) in both {
                    assert!(Arc::ptr_eq(&a, &b), "{change:?} {}", a.name);
                }
            }
            for t in planned(&seen[1]) {
                let moved = t.indexes.iter().any(|i| i.moved > 0);
                assert!(t.heap == 0 && t.short.is_none() && !moved, "{change:?}");
            }
            // One that has a table more has other plans.
            define(&all[1], &["create table own (a int)"]).await;
            let own = all[1].last_committed().await.unwrap();
            assert!(!is_planned_alike(&seen[0], &own));
            drop((seen, own, all));
            shared.sweep();
            assert!(shared.is_empty(), "{change:?}");
        }
    });
}

/// AC-801, AC-802: whatever several databases define, in whatever order, each has what its rows say.
#[test]
fn every_catalog_is_what_its_own_rows_say() {
    let seeds = std::env::var("PSCALE_FUZZ_SEEDS").map_or(12, |n| n.parse().unwrap());
    let mut met = 0;
    for seed in 0_u64..seeds {
        met += run(async {
            let (store, shared) = (open(&Disk::default()), Shared::default());
            let mut dbs = databases(&store, &["x", "y", "z"], &shared).await;
            let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
            let mut below = |n: u64| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state % n
            };
            let mut met = 0;
            for _ in 0..60 {
                let (n, t, c) = (below(3) as usize, below(3), below(3));
                let sql = match below(12) {
                    0..3 => format!("create table t{t} (a int primary key, b int default {c})"),
                    3 => format!("create table t{t} (a serial, b int unique, c0 int)"),
                    4 => format!("drop table t{t} cascade"),
                    5 => format!("alter table t{t} add column c{c} int default 7"),
                    6 => format!("alter table t{t} drop column c{c}"),
                    7 => format!("create index i{c} on t{t} (b)"),
                    8 => format!("alter table t{t} add check (b > {c})"),
                    9 => format!("create view v{c} as select b from t{t}"),
                    10 => format!("truncate t{t}"),
                    _ => format!("drop index i{c}"),
                };
                // Most are for all three, as a migration is.
                let some = if below(4) == 0 { n..n + 1 } else { 0..3 };
                let commits = below(4) > 0;
                for db in &dbs[some] {
                    let mut s = Session::new(db, ReadCommitted);
                    match s.ddl(&sql).await {
                        Ok(_) if commits => s.commit().await,
                        _ => s.undo(),
                    }
                }
                if below(10) == 0 {
                    let id = dbs[n].id();
                    let again = Database::open(store.clone(), id).await.unwrap();
                    dbs[n] = Arc::new(again.sharing(&shared));
                }
                let seen = dbs[n].last_committed().await.unwrap();
                let own = Database::open(store.clone(), dbs[n].id()).await.unwrap();
                let own = own.last_committed().await.unwrap();
                assert_eq!(said(&seen), said(&own), "seed {seed}: {sql}");
                let other = dbs[(n + 1) % 3].last_committed().await.unwrap();
                met += common(&seen, &other);
            }
            drop(dbs);
            shared.sweep();
            assert!(shared.is_empty(), "seed {seed}");
            met
        });
    }
    // An id that one of them used up parts what it makes from then on, so not every seed has some.
    assert!(met as u64 > seeds, "{met}");
}

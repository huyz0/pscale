//! Foreign keys in the catalog: what is stored of them, who tells of whom, and what goes with what.

mod session;

use std::sync::Arc;

use pscale_catalog::{Database, Snapshot};
use pscale_sql::foreign::{ForeignKey, RefAction};
use pscale_txn::Isolation::ReadCommitted;
use session::common::run;
use session::{Session, code, define, fresh, through};

/// The stored foreign keys, and all notes of what names what.
async fn stored(db: &Arc<Database>) -> [Vec<Vec<u8>>; 2] {
    let mut s = Session::new(db, ReadCommitted);
    s.catalog().await;
    [
        through(&s, 16, 0, db.home()).await,
        through(&s, 13, 0, db.home()).await,
    ]
}

async fn seen(db: &Arc<Database>) -> Arc<Snapshot> {
    Session::new(db, ReadCommitted).catalog().await
}

fn of(s: &Snapshot, table: &str) -> Vec<ForeignKey> {
    let t = s.find("public", table).unwrap();
    t.foreign.iter().map(|k| (**k).clone()).collect()
}

const TABLES: &[&str] = &[
    "create table p (id int primary key, a int, b text, unique (b, a))",
    "create table c (id int primary key, p int, x text, y int, z int)",
];

/// Both tables know of a key, the one it refers to by its id, also after the database was opened again.
#[test]
fn a_key_is_known_on_both_sides_and_read_back_as_it_was() {
    run(async {
        let (store, db) = fresh().await;
        define(&db, TABLES).await;
        define(
            &db,
            &[
                "alter table c add constraint k foreign key (y, x) references p (a, b) match full
                 on delete set null (x) on update cascade deferrable initially deferred not valid,
               add foreign key (p) references p on delete set default on update restrict",
            ],
        )
        .await;
        let made = seen(&db).await;
        let keys = of(&made, "c");
        let p = made.find("public", "p").unwrap();
        let k = keys.iter().find(|k| k.name == "k").unwrap();
        assert_eq!(
            (&*k.columns, &*k.keys, &*k.set),
            (&[3, 2][..], &[1, 2][..], &[2][..])
        );
        assert_eq!(
            (k.on_delete, k.on_update),
            (RefAction::SetNull, RefAction::Cascade)
        );
        assert!(k.full && k.deferrable && k.deferred && !k.valid);
        assert_eq!((k.of, k.index), (p.def.id, p.indexes[0].id));
        let plain = keys.iter().find(|k| k.name == "c_p_fkey").unwrap();
        assert_eq!(
            (plain.index, &*plain.keys),
            (p.primary_key_id.unwrap(), &[0][..])
        );
        assert_eq!(
            (plain.on_delete, plain.on_update),
            (RefAction::SetDefault, RefAction::Restrict)
        );
        assert!(plain.valid && !plain.deferrable && !plain.full && plain.set.is_empty());
        let referred: Vec<u32> = p.referred.iter().map(|k| k.id).collect();
        assert_eq!(referred, keys.iter().map(|k| k.id).collect::<Vec<_>>());
        assert!(p.foreign.is_empty() && made.find("public", "c").unwrap().referred.is_empty());

        let again = Arc::new(Database::open(store, db.id()).await.unwrap());
        assert_eq!(of(&*seen(&again).await, "c"), keys);
        // Its number is nobody else's.
        define(&again, &["create table n (i int)"]).await;
        let n = seen(&again).await.find("public", "n").unwrap().def.id;
        assert!(keys.iter().all(|k| k.id < n));
    });
}

#[test]
fn nothing_is_left_of_a_key_that_went() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, TABLES).await;
        let bare = stored(&db).await;
        let add = "alter table c add constraint k foreign key (y, x) references p (a, b)";
        for gone in [
            &["alter table c drop constraint k"][..],
            &[
                "alter table c rename constraint k to l",
                "alter table c drop constraint l",
            ],
            &[
                "alter table c alter constraint k deferrable",
                "alter table c validate constraint k",
                "alter table c drop constraint k",
            ],
            &[
                "alter table p drop constraint p_b_a_key cascade",
                "alter table p add unique (b, a)",
            ],
            &[
                "alter table c alter y type bigint",
                "alter table p alter b type varchar",
                "alter table p drop constraint p_pkey",
                "alter table p add primary key (id)",
                "alter table c drop constraint k",
                "alter table c alter y type int",
                "alter table p alter b type text",
            ],
        ] {
            define(&db, &[add]).await;
            let [keys, uses] = stored(&db).await;
            assert_eq!(
                (keys.len(), uses.len()),
                (bare[0].len() + 1, bare[1].len() + 2)
            );
            define(&db, gone).await;
            assert!(stored(&db).await == bare, "{gone:?}");
        }
        for gone in ["alter table c drop column x", "alter table c drop column y"] {
            define(&db, &[add, gone, "drop table c", TABLES[1]]).await;
            assert!(stored(&db).await == bare, "{gone}");
        }
        define(&db, &[add, "alter table p drop column b cascade"]).await;
        assert!(stored(&db).await == bare);
        define(
            &db,
            &[
                "alter table c add foreign key (p) references p",
                "drop table p cascade",
            ],
        )
        .await;
        assert!(stored(&db).await == bare);
        define(
            &db,
            &[
                "alter table c add foreign key (p) references c",
                "drop table c",
            ],
        )
        .await;
        assert!(stored(&db).await == bare);
    });
}

/// A key goes by an index, which stays the one that it is when it is built anew.
#[test]
fn a_key_follows_the_index_that_it_goes_by() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, TABLES).await;
        define(&db, &["alter table c add foreign key (y, x) references p (a, b), add foreign key (p) references p"]).await;
        let by = |s: &Snapshot| {
            let p = s.find("public", "p").unwrap();
            assert_eq!(p.referred.len(), 2);
            for k in &p.referred {
                let index = p.indexes.iter().find(|i| i.id == k.index);
                assert!(
                    index.is_some_and(|i| i.columns == [2, 1]) || p.primary_key_id == Some(k.index)
                );
            }
            p.referred.iter().map(|k| k.index).collect::<Vec<_>>()
        };
        let first = by(&*seen(&db).await);
        define(&db, &["alter table p alter a type bigint"]).await;
        let second = by(&*seen(&db).await);
        assert_eq!(first, second);
        define(&db, &["alter table p alter id type bigint"]).await;
        assert_eq!(second, by(&*seen(&db).await));
        // The types no longer go together.
        let mut s = Session::new(&db, ReadCommitted);
        let e = code(s.ddl("alter table c alter p type text").await);
        assert_eq!(e.0, "42804", "{e:?}");
    });
}

/// Who refers to a table waits for who drops it, and the other way round.
#[test]
fn a_table_that_goes_is_not_referred_to() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, TABLES).await;
        let mut drops = Session::new(&db, ReadCommitted);
        drops.ddl("drop table p").await.unwrap();
        let mut refers = Session::new(&db, ReadCommitted);
        let add = "alter table c add foreign key (p) references p";
        let both = async {
            tokio::join!(refers.ddl(add), async move {
                tokio::task::yield_now().await;
                drops.commit().await;
            })
        };
        let (answer, ()) = both.await;
        assert_eq!(code(answer).0, "42P01");
        refers.undo();

        define(&db, TABLES[..1].as_ref()).await;
        let mut refers = Session::new(&db, ReadCommitted);
        refers.ddl(add).await.unwrap();
        let mut drops = Session::new(&db, ReadCommitted);
        let (answer, ()) = tokio::join!(drops.ddl("drop table p"), async move {
            tokio::task::yield_now().await;
            refers.commit().await;
        });
        assert_eq!(code(answer).0, "2BP01");
    });
}

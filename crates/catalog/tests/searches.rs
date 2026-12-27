//! Search indexes in the catalog: who sees one and from when, and what a drop leaves.

mod session;

use std::sync::Arc;

use pscale_catalog::{Database, Directory};
use pscale_sql::search::{Holds, Method, Metric, SearchIndex};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead};
use session::common::{Disk, open, poll_pinned, run};
use session::{Session, code, define, fresh};

const TABLE: &str = "create table t (id int primary key, a vector(2), v vector(3))";
const INDEX: &str = "create index s on t using hnsw (v vector_ip_ops) with (ef_construction=70)";
/// Those over the words of a text.
const TEXTS: [&str; 4] = [
    "create table d (id int primary key, v tsvector, body text)",
    "create index on d using gin (v)",
    "create index on d using gin (to_tsvector('3748', body))",
    "create index on d using bm25 (body) include (id, v, id) with (text_config = simple)",
];

/// The search indexes that a plan of `s` may use, and all of them.
async fn seen(s: &mut Session) -> (Vec<String>, Vec<String>) {
    let c = s.catalog().await;
    let t = c.find("public", "t").unwrap();
    let names = |all: &[SearchIndex]| all.iter().map(|i| i.name.clone()).collect::<Vec<_>>();
    (names(&t.def.searches), names(&t.searches))
}

#[test]
fn a_search_index_is_read_back_as_defined_after_a_restart() {
    run(async {
        let disk = Disk::default();
        let id = {
            let store = open(&disk);
            let dir = Directory::open(store.clone()).await.unwrap();
            let home = dir.create("d", false, |_| 1).await.unwrap();
            let db = Arc::new(Database::open(store, home.id).await.unwrap());
            define(&db, &[TABLE, INDEX, "create index on t using ivfflat (v)"]).await;
            define(&db, &TEXTS).await;
            home.id
        };
        let db = Arc::new(Database::open(open(&disk), id).await.unwrap());
        let mut s = Session::new(&db, ReadCommitted);
        let c = s.catalog().await;
        let t = c.find("public", "t").unwrap();
        assert!(t.indexes.is_empty(), "writers write no entries");
        assert_eq!(t.def.searches, t.searches);
        let [hnsw, ivfflat] = &t.searches[..] else {
            panic!("{t:?}")
        };
        assert_eq!((&*hnsw.name, hnsw.method), ("s", Method::Hnsw));
        assert_eq!(
            (hnsw.holds, &hnsw.columns[..]),
            (Holds::Vector(Metric::InnerProduct), &[2][..])
        );
        assert_eq!(hnsw.options.get("ef_construction"), Some(70));
        assert_eq!(hnsw.options.get("m"), None);
        assert_eq!(
            (&*ivfflat.name, ivfflat.method),
            ("t_v_idx", Method::Ivfflat)
        );
        assert_eq!(ivfflat.holds, Holds::Vector(Metric::L2));
        let last = ivfflat.id;
        assert!(hnsw.id < last);
        let d = c.find("public", "d").unwrap();
        let read = |i: &SearchIndex| (i.name.clone(), i.method, i.holds, i.columns.clone());
        let read: Vec<_> = d.searches.iter().map(read).collect();
        let index = |name: &str, config, column| {
            let holds = Holds::Lexemes(config);
            (name.to_string(), Method::Gin, holds, vec![column])
        };
        let ranked = Holds::Ranked(3748);
        let included = (
            "d_body_id_v_id1_idx".into(),
            Method::Bm25,
            ranked,
            vec![2, 0, 1, 0],
        );
        let all = [
            index("d_v_idx", None, 1),
            index("d_to_tsvector_idx", Some(3748), 2),
            included,
        ];
        assert_eq!(read, all);
        assert_eq!(
            (d.searches[2].key(), d.searches[2].included()),
            (Some(2), &[0, 1, 0][..])
        );
        let last = d.searches[2].id;
        // Its id is not given again.
        s.ddl("create table u (a int)").await.unwrap();
        let u = s.catalog().await;
        assert!(u.find("public", "u").unwrap().def.id > last);
    });
}

#[test]
fn nobody_plans_with_an_index_before_its_commit_or_from_an_older_snapshot() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &[TABLE]).await;
        let none = || (vec![], vec![]);
        let s = || vec!["s".to_string()];
        let mut old = Session::new(&db, RepeatableRead);
        assert_eq!(seen(&mut old).await, none());
        for iso in [ReadCommitted, RepeatableRead] {
            let mut own = Session::new(&db, iso);
            own.ddl(INDEX).await.unwrap();
            assert_eq!(seen(&mut own).await, (vec![], s()), "{iso:?}");
            assert_eq!(seen(&mut Session::new(&db, iso)).await, none());
            // One rolled back is seen by nobody.
        }
        define(&db, &[INDEX]).await;
        for iso in [ReadCommitted, RepeatableRead] {
            let mut later = Session::new(&db, iso);
            assert_eq!(seen(&mut later).await, (s(), s()));
            // A definition of its own hides no other's index.
            later.ddl("create table u (a int)").await.unwrap();
            assert_eq!(seen(&mut later).await, (s(), s()), "{iso:?}");
        }
        assert_eq!(seen(&mut old).await, (vec![], s()));
        // Nor with one that is written anew, for the first time or again.
        for ty in ["bigint", "int"] {
            let anew = format!("alter table t alter id type {ty}");
            for iso in [ReadCommitted, RepeatableRead] {
                let mut own = Session::new(&db, iso);
                for _ in 0..2 {
                    own.ddl(&anew).await.unwrap();
                    assert_eq!(seen(&mut own).await, (vec![], s()), "{iso:?} {ty}");
                }
                assert_eq!(seen(&mut Session::new(&db, iso)).await, (s(), s()));
            }
            define(&db, &[&anew]).await;
            let mut later = Session::new(&db, ReadCommitted);
            later.ddl("create table u (a int)").await.unwrap();
            assert_eq!(seen(&mut later).await, (s(), s()), "{ty}");
        }
    });
}

#[test]
fn a_dropped_index_is_gone_with_its_name_and_a_tables_go_with_it() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &[TABLE, INDEX, "create index b on t (id)"]).await;
        let mut undone = Session::new(&db, ReadCommitted);
        let all = undone.catalog().await;
        let t = all.find("public", "t").unwrap();
        let search = t.searches[0].id;
        undone.ddl("drop index s").await.unwrap();
        assert_eq!(seen(&mut undone).await, (vec![], vec![]));
        undone.ddl("drop index b").await.unwrap();
        assert!(
            undone
                .catalog()
                .await
                .find("public", "t")
                .unwrap()
                .indexes
                .is_empty()
        );
        drop(undone);
        assert_eq!(seen(&mut Session::new(&db, ReadCommitted)).await.0, ["s"]);
        define(&db, &["drop index s"]).await;
        let mut s = Session::new(&db, ReadCommitted);
        let c = s.catalog().await;
        let t = c.find("public", "t").unwrap();
        assert!(t.searches.is_empty() && t.indexes.len() == 1);
        define(&db, &[INDEX]).await;
        let c = Session::new(&db, ReadCommitted).catalog().await;
        let t = c.find("public", "t").unwrap();
        assert!(t.searches[0].id > search);
        // With the table the index's row goes too, or no catalog could be read.
        define(&db, &["drop table t", TABLE, INDEX]).await;
        assert_eq!(seen(&mut Session::new(&db, ReadCommitted)).await.0, ["s"]);
    });
}

/// What `hnsw` says of an expression pgvector would take.
#[test]
fn only_what_the_words_are_of_may_be_an_expression() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &[TABLE, TEXTS[0]]).await;
        for sql in [
            "create index on t using hnsw ((v + v) vector_l2_ops)",
            "create index on d using gin ((v || v))",
            "create index on d using gin (to_tsvector('simple', body || body))",
            "create index on d using gin (v, v)",
        ] {
            let refused = Session::new(&db, ReadCommitted).ddl(sql).await;
            assert_eq!(code(refused).0, "0A000", "{sql}");
        }
    });
}

#[test]
fn writers_go_on_beside_a_new_search_index_and_wait_for_a_drop() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create table w (id int primary key, v vector(3))"]).await;
        let index = "create index s on w using hnsw (v vector_l2_ops)";
        let row = |i| {
            [
                pscale_exec::types::Datum::Int4(i),
                pscale_exec::types::Datum::Null,
            ]
        };
        let mut maker = Session::new(&db, ReadCommitted);
        maker.ddl(index).await.unwrap();
        let mut writer = Session::new(&db, ReadCommitted);
        writer.insert("w", &row(1)).await;
        // Nor does it wait for a writer.
        maker.commit().await;
        // An ordered one does, and a drop.
        for sql in ["create index on w (id)", "drop index s", "drop table w"] {
            let mut other = Session::new(&db, ReadCommitted);
            let mut waits = Box::pin(other.ddl(sql));
            assert!(poll_pinned(waits.as_mut()).is_none(), "{sql}");
        }
        writer.commit().await;
        define(&db, &["drop index s"]).await;
        let gone = Session::new(&db, ReadCommitted).ddl("drop index s").await;
        assert_eq!(code(gone).0, "42704");
    });
}

//! The numbers of sequences: nobody gets one twice, whoever changes the sequence meanwhile and
//! whichever node leads the database, and few of them cost a write.

mod session;

use std::sync::Arc;
use std::time::Duration;

use pscale_catalog::{Database, Directory, Error, OwnNumbers};
use pscale_sql::{SequenceDef, SequenceState};
use pscale_txn::Isolation::ReadCommitted;
use session::common::{Disk, open, run};
use session::{Session, define, fresh};

async fn def(db: &Database, name: &str) -> Arc<SequenceDef> {
    let c = db.last_committed().await.unwrap();
    let found = c.sequences().find(|s| *s.name == *name);
    Arc::clone(found.expect(name))
}

/// `nextval`, `n` times, as a session without changes of its own calls it.
async fn next(db: &Database, name: &str, n: usize) -> Result<Vec<i64>, Error> {
    let mut out = Vec::new();
    loop {
        let s = def(db, name).await;
        let more = n - out.len();
        if db.numbers_at_hand(&s, &OwnNumbers::default(), more, &mut out)? {
            return Ok(out);
        }
        let more = n - out.len();
        if db
            .next_numbers(&s, &OwnNumbers::default(), more, &mut out)
            .await?
        {
            return Ok(out);
        }
    }
}

#[test]
fn numbers_are_logged_by_the_stretch() {
    run(async {
        let (store, db) = fresh().await;
        define(&db, &["create sequence s"]).await;
        for want in 1..=40 {
            assert_eq!(next(&db, "s", 1).await.unwrap(), [want]);
        }
        assert_eq!(next(&db, "s", 1000).await.unwrap().last(), Some(&1040));
        // Another node goes on after what the log has: 32 ahead of what was asked for.
        let other = Database::open(store.clone(), db.id()).await.unwrap();
        let s = def(&other, "s").await;
        let at = other.number(&s, &OwnNumbers::default()).await.unwrap();
        let state = |last, called| SequenceState { last, called };
        assert_eq!(at, Some((state(1072, true), 0)));
        assert_eq!(next(&other, "s", 2).await.unwrap(), [1073, 1074]);
        let at = db.number(&s, &OwnNumbers::default()).await.unwrap();
        assert_eq!(at, Some((state(1040, true), 32)));
    });
}

/// The state of the log changes once for 33 numbers taken one by one, and once for a batch of any
/// length.
#[test]
fn few_numbers_cost_a_write() {
    run(async {
        let (store, db) = fresh().await;
        define(&db, &["create sequence s"]).await;
        let logged = || async {
            let other = Database::open(store.clone(), db.id()).await.unwrap();
            let s = def(&other, "s").await;
            let at = other.number(&s, &OwnNumbers::default()).await.unwrap();
            at.unwrap().0.last
        };
        let mut states = vec![logged().await];
        for _ in 0..330 {
            next(&db, "s", 1).await.unwrap();
            states.push(logged().await);
            next(&db, "s", 0).await.unwrap();
        }
        states.dedup();
        assert_eq!(states.len() - 1, 10, "{states:?}");
        next(&db, "s", 10_000).await.unwrap();
        assert_eq!(logged().await, 10_330 + 32);
    });
}

#[test]
fn sessions_at_once_get_numbers_of_their_own() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create sequence s"]).await;
        let tasks: Vec<_> = (0..8)
            .map(|i| {
                let db = Arc::clone(&db);
                tokio::spawn(async move {
                    let mut all = Vec::new();
                    for _ in 0..50 {
                        let got = next(&db, "s", 1 + i % 3).await.unwrap();
                        assert!(got.is_sorted() && all.last() < got.first());
                        all.extend(got);
                        tokio::task::yield_now().await;
                    }
                    all
                })
            })
            .collect();
        let mut all = Vec::new();
        for t in tasks {
            all.extend(t.await.unwrap());
        }
        all.sort_unstable();
        assert_eq!(all, (1..=all.len() as i64).collect::<Vec<_>>());
    });
}

/// Who asks for a number while a definition changes the sequence waits, and goes on after it.
#[test]
fn a_change_keeps_others_waiting() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create sequence s"]).await;
        assert_eq!(next(&db, "s", 3).await.unwrap(), [1, 2, 3]);
        for (sql, committed, want) in [
            ("alter sequence s increment 10", false, 4),
            ("alter sequence s increment 10", true, 14),
            ("alter sequence s restart with 50", true, 50),
            ("drop sequence s", false, 60),
        ] {
            let mut ddl = Session::new(&db, ReadCommitted);
            ddl.ddl(sql).await.unwrap();
            let asked = {
                let db = Arc::clone(&db);
                tokio::spawn(async move { next(&db, "s", 1).await.unwrap() })
            };
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
            assert!(!asked.is_finished(), "{sql}");
            match committed {
                true => ddl.commit().await,
                false => ddl.undo(),
            }
            let got = asked.await.unwrap();
            // One that waited for what was undone reads the log, which may be ahead.
            match committed {
                true => assert_eq!(got, [want], "{sql}"),
                false => assert!(got[0] >= want, "{sql}: {got:?}"),
            }
            if sql.starts_with("alter sequence s increment 10") && !committed {
                define(&db, &["alter sequence s restart with 4"]).await;
                assert_eq!(next(&db, "s", 1).await.unwrap(), [4]);
            }
        }
    });
}

#[test]
fn an_undone_change_gives_back_what_memory_had() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create sequence s"]).await;
        assert_eq!(next(&db, "s", 3).await.unwrap(), [1, 2, 3]);
        let mut a = Session::new(&db, ReadCommitted);
        a.ddl("alter sequence s increment 5").await.unwrap();
        let mark = a.own.mark();
        assert_ne!(mark, Default::default());
        a.ddl("alter sequence s increment 6").await.unwrap();
        assert_ne!(a.own.mark(), mark);
        // Others see how far it is all the while.
        let known = def(&db, "s").await;
        let seen = db.number(&known, &OwnNumbers::default()).await.unwrap();
        assert_eq!(seen.unwrap().0.last, 3);
        // It never waits for itself, whoever still asks for what it ended.
        assert!(
            !db.next_numbers(&known, &a.own, 1, &mut Vec::new())
                .await
                .unwrap()
        );
        let state = SequenceState {
            last: 9,
            called: true,
        };
        assert!(!db.set_number(&known, &a.own, state).await.unwrap());
        let s = { a.catalog().await }.sequences().next().unwrap().clone();
        let mut out = Vec::new();
        assert!(db.numbers_at_hand(&s, &a.own, 2, &mut out).unwrap());
        assert_eq!(out, [9, 15]);
        a.undo();
        assert_eq!(next(&db, "s", 2).await.unwrap(), [4, 5]);
    });
}

/// The store may end a transaction, and with it its locks, before the session hears of it: what
/// others took or set by then stays.
#[test]
fn a_change_undone_late_brings_nothing_back() {
    run(async {
        for set in [false, true] {
            let (_, db) = fresh().await;
            define(&db, &["create sequence s"]).await;
            let mut all = next(&db, "s", 10).await.unwrap();
            let mut a = Session::new(&db, ReadCommitted);
            a.ddl("alter sequence s increment 5").await.unwrap();
            a.txn.rollback();
            if set {
                let s = def(&db, "s").await;
                let state = SequenceState {
                    last: 1000,
                    called: true,
                };
                assert!(
                    db.set_number(&s, &OwnNumbers::default(), state)
                        .await
                        .unwrap()
                );
            }
            all.extend(next(&db, "s", 1).await.unwrap());
            // Another halts it before the first undoes its own.
            let mut b = Session::new(&db, ReadCommitted);
            b.ddl("alter sequence s increment 7").await.unwrap();
            a.own.undo(Default::default());
            b.undo();
            all.extend(next(&db, "s", 100).await.unwrap());
            assert!(all.is_sorted_by(|a, b| a < b), "{all:?}");
            assert_eq!(all[10] > 1000, set);
        }
    });
}

/// A definition's locks are gone before what it changed in memory is undone, so this may come while
/// another session already writes the row: nobody else gets the numbers that one starts from.
#[test]
fn a_change_undone_while_another_writes_gives_no_number_twice() {
    run(async {
        let disk = Disk::default();
        let store = open(&disk);
        let dir = Directory::open(store.clone()).await.unwrap();
        let home = dir.create("d", false, |_| 1).await.unwrap();
        let db = Database::open(store, home.id).await.unwrap();
        let db = Arc::new(db);
        define(&db, &["create sequence s"]).await;
        let mut all = next(&db, "s", 3).await.unwrap();
        let s = def(&db, "s").await;
        let mut a = Session::new(&db, ReadCommitted);
        a.ddl("alter sequence s increment 5").await.unwrap();
        let other = tokio::spawn({
            let db = Arc::clone(&db);
            async move { next(&db, "s", 3).await.unwrap() }
        });
        // Until it waits for the row.
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        a.txn.rollback();
        a.own.undo(Default::default());
        disk.0.lock().unwrap().sync_takes = Duration::from_millis(100);
        // One that needs nothing but what is in memory.
        let third = std::thread::spawn({
            let db = Arc::clone(&db);
            move || {
                let mut got = Vec::new();
                for _ in 0..50 {
                    let own = OwnNumbers::default();
                    db.numbers_at_hand(&s, &own, 1, &mut got).unwrap();
                    std::thread::sleep(Duration::from_millis(1));
                }
                got
            }
        });
        all.extend(other.await.unwrap());
        disk.0.lock().unwrap().sync_takes = Duration::ZERO;
        all.extend(third.join().unwrap());
        all.extend(next(&db, "s", 100).await.unwrap());
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), n);
    });
}

/// A commit that fails has released the locks, too: who waited and who comes later take turns.
#[test]
fn a_change_whose_commit_fails_leaves_one_sequence() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create sequence s"]).await;
        let mut all = next(&db, "s", 10).await.unwrap();
        let mut a = Session::new(&db, ReadCommitted);
        a.ddl("alter sequence s increment 5").await.unwrap();
        let take = |n: usize| {
            let db = Arc::clone(&db);
            tokio::spawn(async move {
                let mut got = Vec::new();
                for _ in 0..40 {
                    got.extend(next(&db, "s", n).await.unwrap());
                    tokio::task::yield_now().await;
                }
                got
            })
        };
        let mut tasks = vec![take(1), take(40)];
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        a.txn.rollback();
        a.own.forget(false);
        tasks.push(take(7));
        for t in tasks {
            all.extend(t.await.unwrap());
        }
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), n);
    });
}

#[test]
fn setval_moves_it_for_everybody() {
    run(async {
        let (store, db) = fresh().await;
        define(&db, &["create sequence s"]).await;
        assert_eq!(next(&db, "s", 3).await.unwrap(), [1, 2, 3]);
        let s = def(&db, "s").await;
        let own = OwnNumbers::default();
        for (called, want) in [(true, 101), (false, 100)] {
            let state = SequenceState { last: 100, called };
            assert!(db.set_number(&s, &own, state).await.unwrap());
            let other = Database::open(store.clone(), db.id()).await.unwrap();
            let seen = other.number(&s, &own).await.unwrap();
            assert_eq!(seen, Some((state, 0)));
            assert_eq!(next(&db, "s", 1).await.unwrap(), [want]);
        }
        // One that was looked up before a definition changed it is to be looked up again.
        define(&db, &["alter sequence s cycle"]).await;
        let state = SequenceState {
            last: 7,
            called: true,
        };
        assert!(!db.set_number(&s, &own, state).await.unwrap());
        assert!(!db.next_numbers(&s, &own, 1, &mut Vec::new()).await.unwrap());
        assert_eq!(db.number(&s, &own).await.unwrap(), None);
        assert_eq!(next(&db, "s", 1).await.unwrap(), [101]);
    });
}

/// The last numbers of a sequence that ends are given out, though a stretch would go past it.
#[test]
fn a_sequence_ends_at_its_limit() {
    run(async {
        let (_, db) = fresh().await;
        let all = [
            "create sequence s maxvalue 5",
            "create sequence c maxvalue 3 cycle",
        ];
        define(&db, &all).await;
        assert_eq!(next(&db, "s", 3).await.unwrap(), [1, 2, 3]);
        for _ in 0..2 {
            let e = next(&db, "s", 3).await.unwrap_err();
            let Error::Sql(e) = e else { panic!("{e:?}") };
            assert_eq!(e.code.to_string(), "2200H");
        }
        assert_eq!(next(&db, "c", 8).await.unwrap(), [1, 2, 3, 1, 2, 3, 1, 2]);
    });
}

/// Who drops a sequence with what uses it waits for another that drops the table, and needs it no more.
#[test]
fn what_uses_a_sequence_may_go_first() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create sequence s"]).await;
        let id = def(&db, "s").await.id;
        let t = format!("create table t (a int default nextval('{id}'))");
        define(&db, &[&t]).await;
        let mut a = Session::new(&db, ReadCommitted);
        a.ddl("drop table t").await.unwrap();
        let other = Arc::clone(&db);
        let b = tokio::spawn(async move {
            let mut b = Session::new(&other, ReadCommitted);
            let notices = b.ddl("drop sequence s cascade").await.unwrap();
            b.commit().await;
            notices.len()
        });
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(!b.is_finished());
        a.commit().await;
        assert_eq!(b.await.unwrap(), 0);
        let c = db.last_committed().await.unwrap();
        assert_eq!(c.sequences().count(), 0);
    });
}

//! What one transaction exported, read by others in a group that the first one never looked at and
//! that keeps no version for later.

#[path = "../../store/tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "../../store/tests/cluster/mod.rs"]
mod cluster;
mod session;
#[path = "../../store/tests/spanning/mod.rs"]
mod spanning;

use std::sync::Arc;

use cell::{Cell, small};
use cluster::World;
use pscale_catalog::{Database, Groups, TxnCatalog, Unnamed};
use pscale_exec::types::Datum;
use pscale_store::{Limits, Txn};
use pscale_txn::BeginOptions;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead};
use session::Session;
use session::common::{self, run};
use spanning::{DB, ERROR, start};

fn begin(db: &Database, read_only: bool) -> Txn {
    let opts = BeginOptions {
        spread: Some(DB),
        read_only,
        ..BeginOptions::new(RepeatableRead)
    };
    db.store().begin(opts, Limits::default()).unwrap()
}

#[test]
fn a_group_keeps_a_pinned_view_that_nobody_read_there() {
    run(async {
        let mut w = World::new(1, 3, 3);
        w.cell = Some(Cell::default());
        w.settings = small();
        w.settings.clock_error = Some(ERROR);
        w.settings.txn.fold_bytes = 1;
        w.settings.txn.several_groups = true;
        w.start_all();
        let leaders: Vec<_> = (1..=3).map(|g| w.elect(g)).collect();
        let groups = Groups {
            all: vec![1, 2, 3],
            unnamed: Unnamed::Home,
        };
        let home = w.store(leaders[0], 1);
        let db = w.until(Database::open_among(home, DB, groups)).await;
        let db = Arc::new(db.unwrap());
        let session = || Session {
            own: Default::default(),
            db: Arc::clone(&db),
            txn: start(db.store(), DB, ReadCommitted),
            catalog: TxnCatalog::default(),
            iso: ReadCommitted,
            reads: Default::default(),
            seen: None,
        };
        let put = async |w: &mut World, a: i32| {
            let mut s = session();
            let made = async {
                s.insert("t", &[Datum::Int4(a), Datum::Int4(a)]).await;
                s.commit().await;
            };
            w.until(made).await;
            let there = w.store(leaders[1], 2);
            w.until(there.maintain()).await.unwrap();
        };
        let mut s = session();
        let made = async {
            let sql = "create table t (a int primary key, b int) with (pscale.group = 2)";
            s.ddl(sql).await.unwrap();
            s.commit().await;
        };
        w.until(made).await;
        put(&mut w, 1).await;
        let mut refused = 0;
        for (exporter, importer) in [(true, true), (false, true), (false, false)] {
            for pinned in [true, false] {
                let t = begin(&db, exporter);
                let ts = t.view().unwrap().ts();
                let pin = match pinned {
                    true => Some(w.until(db.pin(&t)).await.unwrap()),
                    false => None,
                };
                for a in 2..12 {
                    w.run(std::time::Duration::from_millis(2));
                    put(
                        &mut w,
                        a * 100
                            + i32::from(pinned)
                            + i32::from(exporter) * 2
                            + i32::from(importer) * 4,
                    )
                    .await;
                }
                let other = begin(&db, importer);
                assert_eq!(w.until(other.see_as(ts, DB)).await, Ok(true));
                let read = async {
                    let at = other.at(2).await?;
                    at.read(other.view()?, &DB.to_be_bytes(), |_| ()).await
                };
                let got = w.until(read).await.map_err(|e| e.sqlstate());
                match pinned {
                    true => assert_eq!(got, Ok(()), "{exporter} {importer}"),
                    // Until files are merged one that only reads finds what it needs.
                    false => refused += usize::from(got == Err("40001")),
                }
                drop(pin);
            }
        }
        assert!(refused >= 2, "{refused} of 3");

        // A table of another session, which this one's own catalog has and the shared copy has not.
        let mut mine = session();
        w.until(mine.ddl("create table mine (a int primary key)"))
            .await
            .unwrap();
        let mut s = session();
        let made = async {
            let sql = "create table u (a int primary key, b int) with (pscale.group = 3)";
            s.ddl(sql).await.unwrap();
            s.insert("u", &[Datum::Int4(1), Datum::Int4(1)]).await;
            s.commit().await;
        };
        w.until(made).await;
        mine.txn.statement().unwrap();
        w.until(mine.catalog()).await;
        let pin = w.until(db.pin(&mine.txn)).await.unwrap();
        for a in 2..12 {
            w.run(std::time::Duration::from_millis(2));
            let mut s = session();
            let made = async {
                s.insert("u", &[Datum::Int4(a), Datum::Int4(a)]).await;
                s.commit().await;
            };
            w.until(made).await;
            let there = w.store(leaders[2], 3);
            w.until(there.maintain()).await.unwrap();
        }
        let other = begin(&db, true);
        let ts = pin.view().ts();
        assert_eq!(w.until(other.see_as(ts, DB)).await, Ok(true));
        let read = async {
            let at = other.at(3).await?;
            at.read(other.view()?, &DB.to_be_bytes(), |_| ()).await
        };
        assert_eq!(w.until(read).await, Ok(()));
    });
}

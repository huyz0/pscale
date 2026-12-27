#[path = "../../tests/session/mod.rs"]
mod session;

use std::sync::Arc;

use pscale_exec::memory::MemoryBudget;
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;
use pscale_sql::parse::parse;
use pscale_sql::utility::{Utility, utility};
use pscale_txn::Isolation::ReadCommitted;
use session::common::{Disk, open, run};
use session::{Session, path, through};

use super::*;
use crate::index::Defined;

#[test]
fn a_step_ends_after_so_many_rows_or_bytes_or_so_much_time() {
    let mut pace = Pace::new();
    for rows in [4_096, 8_192, 16_384, 32_768, 65_536, 65_536] {
        assert!(pace.goes_on((rows - 1, BYTES - 1), Duration::from_millis(79)));
        assert!(!pace.goes_on((rows, 0), Duration::ZERO));
        assert!(!pace.goes_on((1, 8 << 20), Duration::ZERO));
        assert!(!pace.goes_on((1, 0), Duration::from_millis(80)));
        assert!(pace.goes_on((0, 0), Duration::from_secs(80)));
        // One that was cut short is no reason to take more.
        pace.done_alone(rows - 1);
        assert_eq!(pace.rows, rows);
        pace.done_alone(rows);
    }
}

#[test]
fn sixteen_small_steps_follow_a_large_one_that_failed() {
    let mut pace = Pace::new();
    pace.done_alone(4_096);
    pace.small();
    for _ in 0..16 {
        assert!(pace.small > 0);
        pace.done(1_024);
    }
    assert_eq!((pace.small, pace.rows), (0, 4_096));
}

/// AC-660: a machine that stood still for all the time of a step before it read a row. Such a step still gets on, and
/// does not take that for the end of the table.
#[test]
fn a_step_whose_time_was_over_before_it_read_misses_no_row() {
    run(async {
        let store = open(&Disk::default());
        let db = Arc::new(Database::open(store, 7).await.unwrap());
        let mut s = Session::new(&db, ReadCommitted);
        s.ddl("create table t (a int primary key, b int)")
            .await
            .unwrap();
        for a in 0..20 {
            s.insert("t", &[Datum::Int4(a), Datum::Int4(-a)]).await;
        }
        s.commit().await;

        let sql = "create index concurrently i on t (b)";
        let c = match utility(&parse(sql, true).unwrap()[0], sql).unwrap() {
            Some(Utility::CreateIndex(c)) => c,
            other => panic!("{other:?}"),
        };
        let (memory, style) = (MemoryBudget::new(1 << 20), Style::default());
        let by = Building {
            memory: &memory,
            style: &style,
        };
        let made = db.define_online(&c, &path(), (by, None)).await.unwrap();
        let Some((Defined::Index(table, index), heap)) = made else {
            panic!("it is to be filled");
        };
        let built = Built {
            table,
            index,
            heap,
            limit: None,
        };
        let mut pace = Pace {
            reads: Duration::ZERO,
            ..Pace::new()
        };
        let step = db.fill_alone(built, None, (by, None, &mut pace)).await;
        let step = step.unwrap().expect("nobody writes the table");
        assert!(step.last.is_none() && step.left.is_empty());
        let s = Session::new(&db, ReadCommitted);
        assert_eq!(through(&s, table, index, db.home()).await.len(), 20);
    });
}

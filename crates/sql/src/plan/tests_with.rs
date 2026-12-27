//! In which order the writes of a statement with a `WITH` run, and which of them it waits for.

use std::sync::Arc;

use pscale_exec::ops::Ready;

use super::program::{Part, Program, Views};
use super::tests::DDL;
use super::{PlanSettings, plan_with};
use crate::catalog::MemCatalog;
use crate::{Settings, SqlError, bind_sql};

fn program(sql: &str) -> Result<Program, SqlError> {
    let mut c = MemCatalog::new();
    c.apply_ddl(DDL).expect("ddl");
    let b = bind_sql(&c, &Settings::default(), sql, &[])?;
    let query = plan_with(&b, &PlanSettings::default())?;
    Program::new(&Arc::new(Ready::new(query)), &Views::default())
}

/// The init values that the writes before the statement's own and after it fill.
fn order(sql: &str) -> (Vec<usize>, Vec<usize>) {
    match program(sql).expect("plans") {
        Program::With(w) => {
            let init = |parts: &[Part]| parts.iter().map(|p| p.init).collect();
            (init(&w.before), init(&w.after))
        }
        other => panic!("no writes in a WITH: {other:?}"),
    }
}

#[test]
fn a_write_waits_for_those_it_reads_and_no_others() {
    let d = "with d as (delete from t where a = 1 returning a)";
    let read = order(&format!("{d} insert into t select a + 1, 2 from d"));
    assert_eq!((read.0.len(), read.1.len()), (1, 0));
    let unread = order(&format!("{d} insert into t values (2, 2)"));
    assert_eq!((unread.0.len(), unread.1.len()), (0, 1));
    // One that only another write reads waits with that.
    let chain = |main: &str| {
        order(&format!(
            "{d}, e as (update t set b = 1 from d where t.a = d.a + 1 returning t.a) {main}"
        ))
    };
    let (before, after) = chain("insert into t values (2, 2)");
    assert_eq!((before.len(), after.len()), (0, 2));
    assert!(after[0] < after[1], "{after:?}");
    // Else the last goes first.
    let (_, after) = order(&format!(
        "{d}, i as (insert into t values (3, 3)) insert into t values (2, 2)"
    ));
    assert!(after[0] > after[1], "{after:?}");
    let (before, after) = chain("insert into t select a, 2 from e");
    assert_eq!((before.len(), after.len()), (2, 0));
    assert!(before[0] < before[1], "{before:?}");
}

#[test]
fn a_query_waits_for_every_write() {
    let (before, after) = order(
        "with d as (delete from t where a = 1), i as (insert into t values (3, 3) returning a) \
         select a from i",
    );
    assert_eq!((before.len(), after.len()), (2, 0));
    assert!(
        before[0] > before[1],
        "the one that is read first: {before:?}"
    );
}

#[test]
fn rows_that_an_unread_write_changes_are_not_locked() {
    let with = |from: &str| {
        let sql = format!("with w as (update t set b = 1 returning a) select 1 from {from}");
        program(&sql)
            .map(|_| ())
            .map_err(|e| e.code.as_str().to_owned())
    };
    assert_eq!(with("t for update"), Err("0A000".into()));
    assert_eq!(with("u for update"), Ok(()));
    assert_eq!(with("t"), Ok(()));
    assert_eq!(with("t, w for update of t"), Ok(()));
}

#[test]
fn queries_of_a_with_are_not_paired_by_guesses() {
    // Each is guessed to have 5 of a thousand rows, and is joined to `f` alone.
    for of in ["b = 1", "b = 1 and c = 'x'"] {
        let sql = format!(
            "with p as materialized (select a, b from t where {of}), q as materialized (select a, b from t where {of})
             select f.a from t f, p, q where f.a = p.a and f.b = q.b"
        );
        let plan = format!(
            "{:?}",
            super::tests::root(&sql, super::PlanSettings::default())
        );
        assert!(
            plan.contains("HashJoin") && !plan.contains("NestedLoop"),
            "{plan}"
        );
    }
}

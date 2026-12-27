//! Rows that whoever runs a query gives it, as those a write in a `WITH` returns: every reader gets
//! all of them, and they count against its memory.

use std::sync::Arc;

use pscale_exec::batch::Batch;
use pscale_exec::error::Result;
use pscale_exec::expr::Expr;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Ready, Run, Settings};
use pscale_exec::plan::{InitValue, PhysicalPlan as P, Query};
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};

fn schema() -> Vec<Field> {
    vec![Field::new("a", SqlType::of(TypeKind::Int4), true)]
}

/// A run of `root` that lends the rows of one init value.
fn run(root: P, budget: &MemoryBudget) -> Run {
    let init = vec![InitValue::Work(schema())];
    let settings = Settings {
        params: [].into(),
        style: Default::default(),
        now: None,
        session: None,
        budget: budget.clone(),
        interrupt: None,
        helpers: None,
        watch: None,
        learns: None,
    };
    let ready = Arc::new(Ready::lending(Query { init, root }));
    Run::new(ready, settings, Arc::new(MemSource::new())).expect("a run")
}

fn values(of: impl Iterator<Item = i32>) -> P {
    P::Values {
        schema: schema(),
        rows: of.map(|v| vec![Expr::lit(Datum::Int4(v))]).collect(),
    }
}

fn given() -> P {
    P::Common {
        called: None,
        index: 0,
        schema: schema(),
    }
}

/// Gives `to` what `from` makes.
fn give(from: P, to: &mut Run, budget: &MemoryBudget) -> Result<()> {
    let (mut from, mut batch) = (run(from, budget), Batch::empty());
    while from.next(&mut batch)? {
        to.give_rows(0, &batch)?;
    }
    Ok(())
}

fn rows(run: &mut Run) -> Vec<Datum> {
    let (mut all, mut batch) = (Vec::new(), Batch::empty());
    while run.next(&mut batch).expect("rows") {
        all.extend((0..batch.rows()).map(|i| batch.row(i)[0].clone()));
    }
    all
}

#[test]
fn each_reader_reads_all_that_was_given_wherever_it_went() {
    let budget = MemoryBudget::new(1 << 20);
    let twice = P::Append {
        inputs: vec![given(), given()],
        schema: schema(),
    };
    let mut first = run(twice.clone(), &budget);
    give(values(1..4), &mut first, &budget).expect("fits");
    give(values(4..6), &mut first, &budget).expect("fits");
    let all: Vec<Datum> = (1..6).chain(1..6).map(Datum::Int4).collect();
    assert_eq!(rows(&mut first), all);
    // Another query goes on with them, though they have been read.
    let mut second = run(twice, &budget);
    second.swap_values(&mut first);
    drop(first);
    assert_eq!(rows(&mut second), all);
    drop(second);
    assert_eq!(budget.used(), 0, "everything is given back");
}

#[test]
fn none_is_an_answer_too() {
    let budget = MemoryBudget::new(1 << 20);
    let mut run = run(given(), &budget);
    run.give_rows(0, &Batch::empty()).expect("nothing to keep");
    assert_eq!(rows(&mut run), []);
}

#[test]
fn what_is_given_counts() {
    let budget = MemoryBudget::new(64 << 10);
    let mut to = run(given(), &budget);
    let all = (0..100).try_for_each(|_| give(values(0..1_000), &mut to, &budget));
    assert_eq!(all.expect_err("too much").state.code(), "53200");
    drop(to);
    assert_eq!(budget.used(), 0, "everything is given back");
}

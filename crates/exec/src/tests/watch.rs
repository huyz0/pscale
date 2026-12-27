//! What a watched run counts of each node.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::join::{keyed, scan};
use super::ops::table;
use crate::batch::Batch;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Ready, Run, Seen, Settings, Watch};
use crate::plan::{InitValue, JoinKind, PhysicalPlan, Query, TableRef};
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

/// A clock that goes on by one whenever it is read.
fn tick() -> u64 {
    static NOW: AtomicU64 = AtomicU64::new(0);
    NOW.fetch_add(1, Ordering::Relaxed)
}

fn numbers(source: &mut MemSource, id: u64, rows: i64) -> TableRef {
    let column = |name| Field::new(name, SqlType::INT8, true);
    let mut t = table(vec![column("k"), column("v")]);
    t.id = id;
    let rows: Vec<_> = (0..rows).map(|k| vec![Datum::Int8(k); 2]).collect();
    source.insert(&t, &rows).unwrap();
    t
}

fn less(than: i64) -> Expr {
    Expr::Binary {
        op: BinaryOp::Lt,
        left: Box::new(Expr::col(0)),
        right: Box::new(Expr::lit(Datum::Int8(than))),
    }
}

/// Runs `plan` watched, with a subquery that nobody reads.
fn watched(source: MemSource, unread: &TableRef, plan: PhysicalPlan) -> (Watch, Arc<Ready>, u64) {
    let watch = Arc::new(Watch::new(tick));
    let unread = PhysicalPlan::SeqScan {
        table: unread.clone(),
        projection: vec![0],
        filter: None,
    };
    let query = Query {
        init: vec![InitValue::Subquery(Box::new(unread))],
        root: plan,
    };
    let query = Arc::new(Ready::new(query));
    let settings = Settings {
        params: [].into(),
        style: Default::default(),
        now: None,
        session: None,
        budget: MemoryBudget::new(1 << 26),
        interrupt: None,
        helpers: None,
        watch: Some(Arc::clone(&watch)),
        learns: None,
    };
    let mut run = Run::new(Arc::clone(&query), settings, Arc::new(source)).unwrap();
    let (mut b, mut rows) = (Batch::empty(), 0);
    while run.next(&mut b).unwrap() {
        rows += b.rows() as u64;
    }
    drop(run);
    let watch = Arc::into_inner(watch).expect("the run is over");
    (watch, query, rows)
}

fn counts(s: Seen) -> [u64; 4] {
    [s.loops, s.rows, s.dropped, u64::from(s.by_key)]
}

#[test]
fn a_node_has_its_rows_and_those_its_filter_dropped() {
    let mut source = MemSource::new();
    let t = numbers(&mut source, 1, 5_000);
    let read = PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: vec![0],
        filter: Some(less(4_000)),
    };
    let plan = PhysicalPlan::Filter {
        input: Box::new(read),
        predicate: less(10),
    };
    let (watch, query, rows) = watched(source, &t, plan);
    assert_eq!(rows, 10);
    let PhysicalPlan::Filter { input, .. } = &query.root else {
        unreachable!()
    };
    let (above, below) = (watch.seen(&query.root), watch.seen(input));
    assert_eq!(counts(above), [1, 10, 3_990, 0]);
    assert_eq!(counts(below), [1, 4_000, 1_000, 0]);
    // A node's times have those of its input in them.
    assert!(above.first <= above.total && below.first <= below.total);
    assert!(0 < below.total && below.total < above.total);
    assert!(below.first < below.total);
    let InitValue::Subquery(unread) = &query.init[0] else {
        unreachable!()
    };
    assert_eq!(watch.seen(unread), Seen::default());
}

#[test]
fn a_join_that_asks_for_keys_is_noted_on_the_side_it_asked() {
    let mut source = MemSource::new();
    let small = numbers(&mut source, 1, 3);
    let large = numbers(&mut source, 2, 5_000);
    let plan = PhysicalPlan::HashJoin {
        left: Box::new(scan(&small)),
        right: Box::new(keyed(&large)),
        kind: JoinKind::Inner,
        keys: vec![(Expr::col(0), Expr::col(0))],
        residual: None,
    };
    let (watch, query, rows) = watched(source, &small, plan);
    assert_eq!(rows, 3);
    let PhysicalPlan::HashJoin { left, right, .. } = &query.root else {
        unreachable!()
    };
    assert_eq!(counts(watch.seen(&query.root)), [1, 3, 0, 0]);
    assert_eq!(watch.seen(&query.root).asks, [false, true]);
    assert_eq!(counts(watch.seen(left)), [1, 3, 0, 0]);
    assert_eq!(counts(watch.seen(right)), [1, 3, 0, 1]);
}

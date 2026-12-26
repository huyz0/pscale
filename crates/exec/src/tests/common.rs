//! Rows computed once for several readers, and recursions.

use std::cell::Cell;

use super::ops::table;
use crate::error::{Result, SqlState};
use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{KeyEnd, RowCursor, TableSource, run_query};
use crate::plan::{
    IndexRef, InitValue, JoinKind, PhysicalPlan as P, Query, Recursion, SortKey, TableRef,
};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, Schema, SqlType};

pub fn fields(n: usize) -> Schema {
    vec![Field::new("x", SqlType::INT8, true); n]
}

/// A table of pairs whose first column is unique, and how often it was scanned and probed.
pub struct Pairs {
    rows: MemSource,
    table: TableRef,
    pub scans: Cell<usize>,
    probes: Cell<usize>,
}

impl Pairs {
    pub fn new(rows: impl Iterator<Item = (i64, i64)>) -> Pairs {
        let t = TableRef {
            id: 40,
            ..table(fields(2))
        };
        let rows = rows.map(|(a, b)| vec![Datum::Int8(a), Datum::Int8(b)]);
        let mut src = MemSource::new();
        src.insert(&t, &rows.collect::<Vec<_>>()).unwrap();
        Pairs {
            rows: src,
            table: t,
            scans: Cell::new(0),
            probes: Cell::new(0),
        }
    }

    pub fn scan(&self) -> P {
        P::SeqScan {
            table: self.table.clone(),
            projection: vec![0, 1],
            filter: None,
        }
    }

    pub fn run(&self, init: Vec<InitValue>, root: P) -> Result<Vec<Vec<Datum>>> {
        self.within(1 << 26, init, root)
    }

    pub fn within(&self, bytes: usize, init: Vec<InitValue>, root: P) -> Result<Vec<Vec<Datum>>> {
        let budget = MemoryBudget::new(bytes);
        let r = run_query(&Query { init, root }, &budget, Env::default(), self);
        assert_eq!(budget.used(), 0);
        r
    }
}

impl TableSource for Pairs {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.scans.set(self.scans.get() + 1);
        self.rows.scan(table)
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.rows.get(table, key, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.rows.range(table, index, lo, hi)
    }

    fn probe(
        &self,
        table: &TableRef,
        index: &IndexRef,
        keys: &[Vec<Datum>],
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.probes.set(self.probes.get() + 1);
        self.rows.probe(table, index, keys)
    }
}

pub fn int(v: i64) -> Expr {
    Expr::lit(Datum::Int8(v))
}

pub fn values(rows: &[i64]) -> P {
    P::Values {
        schema: fields(1),
        rows: rows.iter().map(|v| vec![int(*v)]).collect(),
    }
}

pub fn common(index: usize, columns: usize) -> P {
    P::Common {
        index,
        schema: fields(columns),
        called: None,
    }
}

pub fn filter(input: P, predicate: Expr) -> P {
    P::Filter {
        input: Box::new(input),
        predicate,
    }
}

pub fn project(input: P, exprs: Vec<Expr>) -> P {
    P::Project {
        input: Box::new(input),
        exprs: exprs.into_iter().map(|e| (e, "x".into())).collect(),
    }
}

pub fn limit(input: P, n: i64) -> P {
    P::Limit {
        input: Box::new(input),
        limit: Some(int(n)),
        offset: None,
    }
}

pub fn append(inputs: Vec<P>, columns: usize) -> P {
    P::Append {
        inputs,
        schema: fields(columns),
    }
}

/// The rows of `left` and `right` whose columns `l` and `r` are equal.
pub fn join(left: P, right: P, l: usize, r: usize) -> P {
    P::HashJoin {
        left: Box::new(left),
        right: Box::new(right),
        kind: JoinKind::Inner,
        keys: vec![(Expr::col(l), Expr::col(r))],
        residual: None,
    }
}

pub fn count(input: P) -> P {
    P::HashAggregate {
        input: Box::new(input),
        group_by: vec![],
        aggs: vec![(AggExpr::new(AggFunc::CountStar, None), "n".into())],
    }
}

pub fn plus_one() -> Expr {
    Expr::col(0).binary(BinaryOp::Add, int(1))
}

/// The recursion of `start` and `step`, which reads init value 0, as init value 1.
pub fn recursion(start: P, step: P, distinct: bool, columns: usize) -> Vec<InitValue> {
    vec![
        InitValue::Work(fields(columns)),
        InitValue::Recursion(Box::new(Recursion {
            start,
            step,
            distinct,
            work: 0,
        })),
    ]
}

pub fn numbers(rows: &[Vec<Datum>]) -> Vec<i64> {
    let number = |r: &Vec<Datum>| match r[0] {
        Datum::Int8(v) => v,
        ref d => panic!("{d:?}"),
    };
    rows.iter().map(number).collect()
}

pub const MANY: i64 = 10_000;

pub fn many() -> Pairs {
    Pairs::new((0..MANY).map(|i| (i, i / 10)))
}

#[test]
fn rows_with_two_readers_are_computed_once_and_let_go() {
    let src = many();
    let rows = || vec![InitValue::Rows(Box::new(src.scan()))];
    let both = append(vec![common(0, 2), common(0, 2)], 2);
    let got = src.run(rows(), both.clone()).unwrap();
    let all: Vec<i64> = (0..MANY).chain(0..MANY).collect();
    assert_eq!(numbers(&got), all);
    assert_eq!(src.scans.get(), 1);
    // The second reads on where the first stopped.
    let first = append(vec![limit(common(0, 2), 3), common(0, 2)], 2);
    let got = src.run(rows(), first).unwrap();
    assert_eq!(numbers(&got), (0..3).chain(0..MANY).collect::<Vec<_>>());
    // They are kept until the last has them, and for one not at all.
    let e = src.within(1 << 17, rows(), both).unwrap_err();
    assert_eq!(e.state, SqlState::OutOfMemory);
    let got = src.within(1 << 10, rows(), common(0, 2)).unwrap();
    assert_eq!(got.len(), MANY as usize);
}

#[test]
fn rows_are_computed_only_as_far_as_they_are_read() {
    let src = many();
    let broken = project(
        values(&[1, 0]),
        vec![int(1).binary(BinaryOp::Div, Expr::col(0))],
    );
    let init = || vec![InitValue::Rows(Box::new(broken.clone()))];
    let got = src.run(init(), limit(common(0, 1), 1)).unwrap();
    assert_eq!(numbers(&got), [1]);
    assert!(src.run(init(), values(&[7])).is_ok(), "nobody reads them");
    let e = src.run(init(), common(0, 1)).unwrap_err();
    assert_eq!(e.state, SqlState::DivisionByZero);
}

#[test]
fn a_recursion_ends_when_a_step_adds_nothing() {
    let src = many();
    let less = |n| Expr::col(0).binary(BinaryOp::Lt, int(n));
    let step = |n| project(filter(common(0, 1), less(n)), vec![plus_one()]);
    let init = recursion(values(&[1]), step(5_000), false, 1);
    let got = src.run(init, common(1, 1)).unwrap();
    assert_eq!(numbers(&got), (1..=5_000).collect::<Vec<_>>());
    // Several rows a step, with an empty start, and without a step.
    let init = recursion(values(&[1, 3]), step(4), false, 1);
    let got = src.run(init, common(1, 1)).unwrap();
    assert_eq!(numbers(&got), [1, 3, 2, 4, 3, 4]);
    let init = recursion(values(&[]), step(4), false, 1);
    assert!(src.run(init, common(1, 1)).unwrap().is_empty());
    let init = recursion(values(&[9]), step(4), false, 1);
    assert_eq!(numbers(&src.run(init, common(1, 1)).unwrap()), [9]);
}

#[test]
fn an_endless_recursion_ends_with_its_reader() {
    let src = many();
    let step = project(common(0, 1), vec![plus_one()]);
    let init = recursion(values(&[1]), step, false, 1);
    let got = src.run(init, limit(common(1, 1), 3_000)).unwrap();
    assert_eq!(numbers(&got), (1..=3_000).collect::<Vec<_>>());
}

#[test]
fn an_error_of_a_step_waits_for_the_rows_before_it() {
    let src = many();
    // 1, 2, .. 9, then a division by 0.
    let broken = int(10).binary(BinaryOp::Sub, plus_one());
    let ok = Expr::Binary {
        op: BinaryOp::Add,
        left: Box::new(plus_one()),
        right: Box::new(int(0).binary(BinaryOp::Div, broken)),
    };
    let init = || {
        recursion(
            values(&[1]),
            project(common(0, 1), vec![ok.clone()]),
            false,
            1,
        )
    };
    for n in [1, 2, 5, 8, 9] {
        let got = src.run(init(), limit(common(1, 1), n)).unwrap();
        assert_eq!(numbers(&got), (1..=n).collect::<Vec<_>>());
    }
    let e = src.run(init(), limit(common(1, 1), 10)).unwrap_err();
    assert_eq!(e.state, SqlState::DivisionByZero);
}

#[test]
fn a_distinct_recursion_gives_a_row_once() {
    let src = Pairs::new([(1, 2), (2, 3), (3, 1), (3, 4), (4, 4), (8, 9)].into_iter());
    // From 1, twice there, along a circle.
    let step = || project(join(common(0, 1), src.scan(), 0, 0), vec![Expr::col(2)]);
    let init = recursion(values(&[1, 1]), step(), true, 1);
    let got = src.run(init, common(1, 1)).unwrap();
    assert_eq!(numbers(&got), [1, 2, 3, 4]);
    // Rows without columns are all equal.
    let none = |rows| P::Values {
        schema: vec![],
        rows: vec![vec![]; rows],
    };
    let init = recursion(none(3), common(0, 0), true, 0);
    assert_eq!(src.run(init, common(1, 0)).unwrap().len(), 1);
}

#[test]
fn what_is_the_same_in_each_step_is_read_once() {
    let src = many();
    // The children of 1 to 9, theirs and so on; the root is its own child.
    let start = values(&(1..10).collect::<Vec<_>>());
    let init = recursion(
        start.clone(),
        project(join(common(0, 1), src.scan(), 0, 1), vec![Expr::col(1)]),
        false,
        1,
    );
    let got = src.run(init, common(1, 1)).unwrap();
    let mut got = numbers(&got);
    got.sort_unstable();
    assert_eq!(got, (1..MANY).collect::<Vec<_>>());
    assert_eq!(src.scans.get(), 1);
    // The step on the hashed side: the table is read again in each of the five steps.
    let step = project(join(src.scan(), common(0, 1), 1, 0), vec![Expr::col(0)]);
    let got = src
        .run(recursion(start, step, false, 1), common(1, 1))
        .unwrap();
    assert_eq!(got.len(), MANY as usize - 1);
    assert_eq!(src.scans.get(), 1 + 4);
}

#[test]
fn operators_over_a_join_go_from_step_to_step() {
    let src = many();
    let child = || project(join(common(0, 1), src.scan(), 0, 1), vec![Expr::col(1)]);
    let grouped = |input| P::HashAggregate {
        input: Box::new(input),
        group_by: vec![(Expr::col(0), "x".into())],
        aggs: vec![],
    };
    let sorted = |input| P::Sort {
        input: Box::new(input),
        keys: vec![SortKey {
            expr: Expr::col(0),
            descending: true,
            nulls_first: false,
        }],
    };
    for step in [
        grouped(child()),
        sorted(child()),
        limit(sorted(child()), 1 << 20),
        sorted(grouped(limit(child(), 1 << 20))),
    ] {
        src.scans.set(0);
        let init = recursion(values(&(1..10).collect::<Vec<_>>()), step, false, 1);
        let mut got = numbers(&src.run(init, common(1, 1)).unwrap());
        got.sort_unstable();
        assert_eq!(got, (1..MANY).collect::<Vec<_>>());
        assert_eq!(src.scans.get(), 1);
    }
    // The first rows of each step alone: a cut-off of one step is not the next one's.
    let init = recursion(values(&[1]), limit(sorted(child()), 2), false, 1);
    let got = numbers(&src.run(init, common(1, 1)).unwrap());
    assert_eq!(got, [1, 19, 18, 199, 198, 1_999, 1_998]);
    // What reads no row of a step gives the same in each, computed once.
    for same in [grouped(src.scan()), sorted(src.scan())] {
        src.scans.set(0);
        let few = filter(
            join(same, common(0, 1), 0, 0),
            Expr::col(0).binary(BinaryOp::Lt, int(4)),
        );
        let step = project(few, vec![Expr::col(0).binary(BinaryOp::Add, int(1))]);
        let got = src.run(recursion(values(&[1]), step, false, 1), common(1, 1));
        assert_eq!(numbers(&got.unwrap()), [1, 2, 3, 4]);
        assert_eq!(src.scans.get(), 1);
    }
}

#[test]
fn a_step_finds_its_few_rows_by_an_index() {
    let src = many();
    let keyed = P::Keyed {
        input: Box::new(src.scan()),
        index: IndexRef {
            id: 1,
            name: "i".into(),
            columns: vec![0],
            unique: true,
        },
        pins: 0,
        one: true,
        only: true,
    };
    // From a leaf up to the root, by the parent of each.
    for turned in [false, true] {
        src.probes.set(0);
        let step = match turned {
            false => project(join(common(0, 1), keyed.clone(), 0, 0), vec![Expr::col(2)]),
            true => project(join(keyed.clone(), common(0, 1), 0, 0), vec![Expr::col(1)]),
        };
        let init = recursion(values(&[9_876]), step, true, 1);
        let got = src.run(init, common(1, 1)).unwrap();
        assert_eq!(numbers(&got), [9_876, 987, 98, 9, 0], "turned: {turned}");
        assert_eq!((src.probes.get(), src.scans.get()), (5, 0));
    }
}

#[test]
fn what_a_step_computes_of_its_rows_is_computed_anew() {
    let src = many();
    // The rows of a step twice, and their number: of 1, then of 2 and 1 and 1, ..
    let init = vec![
        InitValue::Work(fields(1)),
        InitValue::Rows(Box::new(common(0, 1))),
        InitValue::Subquery(Box::new(count(common(1, 1)))),
        InitValue::Rows(Box::new(values(&[100, 200]))),
        InitValue::Recursion(Box::new(Recursion {
            start: values(&[1]),
            step: limit(
                append(
                    vec![
                        project(
                            values(&[0]),
                            vec![Expr::InitRef {
                                index: 2,
                                ty: SqlType::INT8,
                            }],
                        ),
                        common(1, 1),
                        common(3, 1),
                    ],
                    1,
                ),
                5,
            ),
            distinct: false,
            work: 0,
        })),
    ];
    let got = src.run(init, limit(common(4, 1), 14)).unwrap();
    let want = [1, 1, 1, 100, 200, 4, 1, 1, 100, 200, 5, 4, 1, 1];
    assert_eq!(numbers(&got), want);
}

#[test]
fn wrong_rows_are_refused_before_any_is_read() {
    let src = many();
    let refused = |init, root| {
        let e = src.run(init, root).unwrap_err();
        assert_eq!(e.state, SqlState::DatatypeMismatch, "{e:?}");
    };
    let one = || InitValue::Rows(Box::new(values(&[1])));
    refused(vec![], common(0, 1));
    refused(vec![one()], common(0, 2));
    refused(vec![InitValue::Rows(Box::new(common(0, 1)))], common(0, 1));
    refused(vec![InitValue::Expr(int(1))], common(0, 1));
    refused(recursion(values(&[1]), src.scan(), false, 1), common(1, 1));
    refused(
        recursion(values(&[1]), common(0, 2), false, 2),
        common(1, 1),
    );
    let mut late = recursion(values(&[1]), values(&[]), false, 1);
    late.reverse();
    refused(late, common(0, 1));
}

#[test]
fn recursions_nest() {
    let src = many();
    let under = |n: i64| Expr::col(0).binary(BinaryOp::Lt, int(n + 1));
    // For each row of a step, down from it to 1; the outer goes on with one more than the most.
    let init = vec![
        InitValue::Work(fields(1)),
        InitValue::Work(fields(1)),
        InitValue::Recursion(Box::new(Recursion {
            start: common(0, 1),
            step: project(
                filter(common(1, 1), int(1).binary(BinaryOp::Lt, Expr::col(0))),
                vec![Expr::col(0).binary(BinaryOp::Sub, int(1))],
            ),
            distinct: false,
            work: 1,
        })),
        InitValue::Recursion(Box::new(Recursion {
            start: values(&[1]),
            step: project(
                filter(
                    limit(
                        P::Sort {
                            input: Box::new(common(2, 1)),
                            keys: vec![SortKey::desc(Expr::col(0))],
                        },
                        2,
                    ),
                    under(3),
                ),
                vec![plus_one()],
            ),
            distinct: false,
            work: 0,
        })),
    ];
    let got = src.run(init, limit(common(3, 1), 8)).unwrap();
    // 1; of 1: 2; of 2 1: 3 2; of 3 2 2 1 1: 4 3; of 4 3 3 ..: 4 again and again.
    assert_eq!(numbers(&got), [1, 2, 3, 2, 4, 3, 4, 4]);
}

//! Running a query's init values as Postgres runs initplans: an expression
//! before the first row, a scalar subquery on its first read and once.
//! Every expected answer was recorded from Postgres 17.12 over
//! `t(a) = {1, 2, 200}`, `u(z) = {7, 8}`, `o(z) = {7}` and an empty `e(a)`.

use std::cell::Cell;

use crate::error::{Result, SqlState};
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{KeyEnd, RowCursor, TableSource, run_query};
use crate::plan::{IndexRef, InitValue, PhysicalPlan, Query, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

fn tab(id: u64, name: &str) -> TableRef {
    TableRef {
        alias: None,
        id,
        name: name.into(),
        columns: vec![Field::new("a", SqlType::INT8, true)],
        primary_key: vec![],
        short: None,
        scan: 0,
        heap: 0,
    }
}

const T: u64 = 1;
const U: u64 = 2;
const O: u64 = 3;
const E: u64 = 4;

/// The source, counting scans of `u` and `o`.
struct Counting {
    rows: MemSource,
    subquery_scans: Cell<usize>,
}

impl TableSource for Counting {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        if matches!(table.id, U | O) {
            self.subquery_scans.set(self.subquery_scans.get() + 1);
        }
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
}

fn source() -> Counting {
    let mut rows = MemSource::new();
    let ints = |v: &[i64]| v.iter().map(|&x| vec![Datum::Int8(x)]).collect::<Vec<_>>();
    rows.insert(&tab(T, "t"), &ints(&[1, 2, 200])).unwrap();
    rows.insert(&tab(U, "u"), &ints(&[7, 8])).unwrap();
    rows.insert(&tab(O, "o"), &ints(&[7])).unwrap();
    rows.insert(&tab(E, "e"), &[]).unwrap();
    Counting {
        rows,
        subquery_scans: Cell::new(0),
    }
}

fn scan(id: u64) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: tab(id, "x"),
        projection: vec![0],
        filter: None,
    }
}

fn a() -> Expr {
    Expr::col(0)
}

fn sub() -> Expr {
    Expr::InitRef {
        index: 0,
        ty: SqlType::INT8,
    }
}

fn int(v: i64) -> Expr {
    Expr::lit(Datum::Int8(v))
}

fn filter(input: PhysicalPlan, predicate: Expr) -> PhysicalPlan {
    PhysicalPlan::Filter {
        input: Box::new(input),
        predicate,
    }
}

fn project(input: PhysicalPlan, e: Expr) -> PhysicalPlan {
    PhysicalPlan::Project {
        input: Box::new(input),
        exprs: vec![(e, "x".into())],
    }
}

/// Runs `root` with `(select z from <sub_table>)` as init value 0, and
/// returns the rows and how often the subquery's table was scanned.
fn run(sub_table: u64, root: PhysicalPlan) -> (Result<Vec<Vec<Datum>>>, usize) {
    let src = source();
    let q = Query {
        init: vec![InitValue::Subquery(Box::new(scan(sub_table)))],
        root,
    };
    let r = run_query(&q, &MemoryBudget::new(1 << 20), Env::default(), &src);
    (r, src.subquery_scans.get())
}

fn ints(v: &[Option<i64>]) -> Vec<Vec<Datum>> {
    v.iter()
        .map(|x| vec![x.map_or(Datum::Null, Datum::Int8)])
        .collect()
}

fn refused(r: Result<Vec<Vec<Datum>>>) -> SqlState {
    r.unwrap_err().state
}

#[test]
fn a_case_arm_no_row_takes_never_runs_its_subquery() {
    // select case when a > 100 then (select z from u) end from t where a < 3
    let case = Expr::Case {
        operand: None,
        whens: vec![(a().binary(BinaryOp::Gt, int(100)), sub())],
        otherwise: None,
    };
    let root = project(filter(scan(T), a().binary(BinaryOp::Lt, int(3))), case);
    let (r, scans) = run(U, root);
    assert_eq!(r.unwrap(), ints(&[None, None]));
    assert_eq!(scans, 0);
}

#[test]
fn an_and_decided_earlier_never_runs_its_subquery() {
    // select a from t where a > 1000 and a = (select z from u): no rows
    let p = Expr::And(vec![
        a().binary(BinaryOp::Gt, int(1000)),
        a().binary(BinaryOp::Eq, sub()),
    ]);
    let (r, scans) = run(U, filter(scan(T), p));
    assert_eq!(r.unwrap(), ints(&[]));
    assert_eq!(scans, 0);
    // select a from t where a > 0 or a = (select z from u): every row
    let p = Expr::Or(vec![
        a().binary(BinaryOp::Gt, int(0)),
        a().binary(BinaryOp::Eq, sub()),
    ]);
    assert_eq!(
        run(U, filter(scan(T), p)).0.unwrap(),
        ints(&[Some(1), Some(2), Some(200)])
    );
    // select a from t where a < 0 or a = (select z from u): 21000
    let p = Expr::Or(vec![
        a().binary(BinaryOp::Lt, int(0)),
        a().binary(BinaryOp::Eq, sub()),
    ]);
    let (r, _) = run(U, filter(scan(T), p));
    assert_eq!(refused(r), SqlState::CardinalityViolation);
}

#[test]
fn an_empty_input_never_runs_its_subquery() {
    // select a from e where a = (select z from u)
    let (r, scans) = run(U, filter(scan(E), a().binary(BinaryOp::Eq, sub())));
    assert_eq!(r.unwrap(), ints(&[]));
    assert_eq!(scans, 0);
    // select (select z from u) from e
    let (r, scans) = run(U, project(scan(E), sub()));
    assert_eq!(r.unwrap(), ints(&[]));
    assert_eq!(scans, 0);
    // select (select z from u) from t where a > 1000: a batch with no row
    let root = project(filter(scan(T), a().binary(BinaryOp::Gt, int(1000))), sub());
    let (r, scans) = run(U, root);
    assert_eq!(r.unwrap(), ints(&[]));
    assert_eq!(scans, 0);
}

#[test]
fn a_qual_over_no_column_gates_its_input() {
    // select a from e where (select z from u) = 1: 21000, as Postgres's
    // one-time filter runs before the scan
    let (r, _) = run(U, filter(scan(E), sub().binary(BinaryOp::Eq, int(1))));
    assert_eq!(refused(r), SqlState::CardinalityViolation);
    // select a from t where (select z from o) = 1: no rows
    let (r, scans) = run(O, filter(scan(T), sub().binary(BinaryOp::Eq, int(1))));
    assert_eq!(r.unwrap(), ints(&[]));
    assert_eq!(scans, 1);
    // select a from t where (select z from o) = 7: every row
    let (r, scans) = run(O, filter(scan(T), sub().binary(BinaryOp::Eq, int(7))));
    assert_eq!(r.unwrap(), ints(&[Some(1), Some(2), Some(200)]));
    assert_eq!(scans, 1);
}

#[test]
fn a_subquery_runs_once_for_every_row() {
    // select a + (select z from o) from t
    let (r, scans) = run(O, project(scan(T), a().binary(BinaryOp::Add, sub())));
    assert_eq!(r.unwrap(), ints(&[Some(8), Some(9), Some(207)]));
    assert_eq!(scans, 1);
    // select (select z from e) from t: null
    let (r, _) = run(E, project(scan(T), sub()));
    assert_eq!(r.unwrap(), ints(&[None, None, None]));
}

#[test]
fn an_init_expression_runs_before_the_first_row() {
    // $1 / 0 over an empty table still raises 22012, as Postgres folds it
    // at plan time; an expression over the subquery reads it once.
    let src = source();
    let budget = MemoryBudget::new(1 << 20);
    let params = [Datum::Int8(4)];
    let env = Env {
        params: &params,
        ..Env::default()
    };
    let p1 = Expr::Param {
        index: 1,
        ty: SqlType::INT8,
    };
    let q = Query {
        init: vec![InitValue::Expr(p1.clone().binary(BinaryOp::Div, int(0)))],
        root: scan(E),
    };
    assert_eq!(
        run_query(&q, &budget, env, &src).unwrap_err().state,
        SqlState::DivisionByZero
    );
    let q = Query {
        init: vec![
            InitValue::Subquery(Box::new(scan(O))),
            InitValue::Expr(sub().binary(BinaryOp::Add, p1)),
        ],
        root: project(
            scan(T),
            Expr::InitRef {
                index: 1,
                ty: SqlType::INT8,
            }
            .binary(BinaryOp::Add, sub()),
        ),
    };
    assert_eq!(
        run_query(&q, &budget, env, &src).unwrap(),
        ints(&[Some(18), Some(18), Some(18)])
    );
    assert_eq!(src.subquery_scans.get(), 1);
    let bad = Query {
        init: vec![],
        root: project(scan(T), sub()),
    };
    assert_eq!(
        run_query(&bad, &budget, env, &src).unwrap_err().state,
        SqlState::DatatypeMismatch
    );
}

#[test]
fn a_failing_subquery_runs_once() {
    // select a from t where a = (select z from u): 21000, one run although
    // the batch is probed for its first failing row
    let (r, scans) = run(U, filter(scan(T), a().binary(BinaryOp::Eq, sub())));
    assert_eq!(refused(r), SqlState::CardinalityViolation);
    assert_eq!(scans, 1);
}

#[test]
fn pseudoconstant_conjuncts_gate_before_the_rest() {
    // select a from t where 100 / (a - 1) = 1 and (select z from o) = 1:
    // no rows and no 22012, as Postgres tests the gate first
    let p = Expr::And(vec![
        int(100)
            .binary(BinaryOp::Div, a().binary(BinaryOp::Sub, int(1)))
            .binary(BinaryOp::Eq, int(1)),
        sub().binary(BinaryOp::Eq, int(1)),
    ]);
    let (r, _) = run(O, filter(scan(T), p.clone()));
    assert_eq!(r.unwrap(), ints(&[]));
    // the same pushed into the scan
    let pushed = |p: Expr| PhysicalPlan::SeqScan {
        table: tab(T, "t"),
        projection: vec![0],
        filter: Some(p),
    };
    let (r, _) = run(O, pushed(p));
    assert_eq!(r.unwrap(), ints(&[]));
    // with the gate open the rest is tested on each row
    let p = Expr::And(vec![
        sub().binary(BinaryOp::Eq, int(7)),
        a().binary(BinaryOp::Gt, int(1)),
    ]);
    let (r, _) = run(O, pushed(p));
    assert_eq!(r.unwrap(), ints(&[Some(2), Some(200)]));
    // select a from e where (select z from u) = 1, pushed into the scan
    let (r, _) = run(U, {
        let mut s = pushed(sub().binary(BinaryOp::Eq, int(1)));
        if let PhysicalPlan::SeqScan { table, .. } = &mut s {
            *table = tab(E, "e");
        }
        s
    });
    assert_eq!(refused(r), SqlState::CardinalityViolation);
}

#[test]
fn a_subquery_reads_only_earlier_init_values() {
    let src = source();
    let budget = MemoryBudget::new(1 << 20);
    let itself = Query {
        init: vec![InitValue::Subquery(Box::new(project(scan(O), sub())))],
        root: project(scan(T), sub()),
    };
    assert_eq!(
        run_query(&itself, &budget, Env::default(), &src)
            .unwrap_err()
            .state,
        SqlState::DatatypeMismatch
    );
}

#[test]
fn a_kept_subquery_value_is_charged_to_the_budget() {
    let src = source();
    let text = || PhysicalPlan::Values {
        schema: vec![Field::new("s", SqlType::TEXT, true)],
        rows: vec![vec![Expr::lit(Datum::Text("x".repeat(100_000).into()))]],
    };
    let q = Query {
        init: vec![InitValue::Subquery(Box::new(text()))],
        root: project(
            scan(T),
            Expr::InitRef {
                index: 0,
                ty: SqlType::TEXT,
            }
            .binary(BinaryOp::Concat, Expr::lit(Datum::Text("".into()))),
        ),
    };
    let r = run_query(&q, &MemoryBudget::new(64 * 1024), Env::default(), &src);
    assert_eq!(refused(r), SqlState::OutOfMemory);
    let r = run_query(&q, &MemoryBudget::new(4 << 20), Env::default(), &src);
    assert_eq!(r.unwrap().len(), 3);
}

#[test]
fn the_gate_closes_at_a_null_conjunct() {
    // select a from t where (select null::int8) = 1 and (select z from u) = 1:
    // no rows, as ExecQual stops at a null qual before the 21000
    let p = Expr::And(vec![
        Expr::null(SqlType::INT8).binary(BinaryOp::Eq, int(1)),
        sub().binary(BinaryOp::Eq, int(1)),
    ]);
    let (r, scans) = run(U, filter(scan(T), p));
    assert_eq!(r.unwrap(), ints(&[]));
    assert_eq!(scans, 0);
}

#[test]
fn a_null_qual_arm_stops_its_row() {
    // select a from (values (null), (1)) v(a) where a > 1000 and a = (select z from u):
    // no rows, as ExecQual stops at the null arm as at a false one
    let values = PhysicalPlan::Values {
        schema: vec![Field::new("a", SqlType::INT8, true)],
        rows: vec![vec![Expr::null(SqlType::INT8)], vec![int(1)]],
    };
    let p = Expr::And(vec![
        a().binary(BinaryOp::Gt, int(1000)),
        a().binary(BinaryOp::Eq, sub()),
    ]);
    let (r, scans) = run(U, filter(values, p));
    assert_eq!(r.unwrap(), ints(&[]));
    assert_eq!(scans, 0);
}

/// A run computes its init values before its first batch: `$1 / 0` over
/// an empty table raises on the first `next`; a run over rows hands out
/// every one, batch by batch.
#[test]
fn a_run_starts_its_init_values_before_the_first_batch() {
    use crate::ops::{Ready, Run, Settings};
    use std::sync::Arc;
    let mut src = MemSource::new();
    src.insert(&tab(E, "e"), &[]).unwrap();
    let rows: Vec<Vec<Datum>> = (0..5_000).map(|i| vec![Datum::Int8(i)]).collect();
    src.insert(&tab(T, "t"), &rows).unwrap();
    let src: Arc<MemSource> = Arc::new(src);
    let settings = Settings {
        params: Arc::from(vec![Datum::Int8(4)]),
        style: crate::scalar::Style::default(),
        now: None,
        session: None,
        budget: MemoryBudget::new(1 << 20),
        interrupt: None,
        helpers: None,
        watch: None,
        learns: None,
    };
    let p1 = Expr::Param {
        index: 1,
        ty: SqlType::INT8,
    };
    let q = Query {
        init: vec![InitValue::Expr(p1.binary(BinaryOp::Div, int(0)))],
        root: scan(E),
    };
    let mut run = Run::new(Arc::new(Ready::new(q)), settings.clone(), src.clone()).unwrap();
    let mut out = crate::batch::Batch::empty();
    assert_eq!(
        run.next(&mut out).unwrap_err().state,
        SqlState::DivisionByZero
    );
    let q = Query {
        init: vec![InitValue::Expr(
            Expr::Param {
                index: 1,
                ty: SqlType::INT8,
            }
            .binary(BinaryOp::Div, int(2)),
        )],
        root: scan(T),
    };
    let mut run = Run::new(Arc::new(Ready::new(q)), settings, src).unwrap();
    let mut n = 0;
    while run.next(&mut out).unwrap() {
        n += out.rows();
    }
    assert_eq!(n, 5_000);
}

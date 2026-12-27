//! A table whose rows lie in three places, of which one is at hand and the others get the plan as code.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use super::*;
use crate::error::{ExecError, SqlState};
use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr};
use crate::interrupt::{Interrupt, Reason};
use crate::ops::{KeyEnd, Ready, RowCursor, Run, Settings};
use crate::plan::code::{decode, encode};
use crate::plan::{IndexRef, InitValue, PhysicalPlan, Query, TableRef};
use crate::testgen::source::MemSource;
use crate::types::{Field, SqlType};

fn table() -> TableRef {
    TableRef {
        alias: None,
        id: 1,
        name: "t".into(),
        columns: vec![Field::new("a", SqlType::INT8, false)],
        primary_key: vec![0],
        short: None,
        heap: 0,
        scan: 0,
    }
}

/// `count` rows from `from` on.
fn some(from: i64, count: i64) -> MemSource {
    let mut src = MemSource::new();
    let rows: Vec<_> = (from..from + count).map(|i| vec![Datum::Int8(i)]).collect();
    src.insert(&table(), &rows).unwrap();
    src
}

/// What another place makes, and how many such are open.
struct There {
    run: Run,
    open: Arc<AtomicUsize>,
}

impl Rows for There {
    fn next(&mut self, out: &mut Batch) -> Result<bool> {
        self.run.next(out)
    }
}

impl Drop for There {
    fn drop(&mut self) {
        self.open.fetch_sub(1, SeqCst);
    }
}

#[derive(Default)]
struct Places3 {
    all: Option<MemSource>,
    here: Option<Arc<MemSource>>,
    there: Vec<Arc<MemSource>>,
    open: Arc<AtomicUsize>,
}

impl TableSource for Places3 {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        let none = ExecError::new(SqlState::InternalError, "rows of all places");
        self.all.as_ref().ok_or(none)?.scan(table)
    }

    fn get(&self, _: &TableRef, _: &[Datum], _: &mut Vec<u8>) -> Result<bool> {
        unreachable!()
    }

    fn range(
        &self,
        _: &TableRef,
        _: &IndexRef,
        _: Option<KeyEnd<'_>>,
        _: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        unreachable!()
    }

    fn pieces(&self, plan: &PhysicalPlan, with: &dyn Constants) -> Result<Option<Pieces>> {
        let mut code = Vec::new();
        if self.all.is_some() || !encode(plan, with, &mut code) {
            return Ok(None);
        }
        let there = self.there.iter().map(|source| {
            let root = decode(&mut &code[..]).unwrap();
            let query = Arc::new(Ready::new(Query { init: vec![], root }));
            self.open.fetch_add(1, SeqCst);
            let run = Run::new(query, settings(&[], None), Arc::clone(source) as _)?;
            let open = Arc::clone(&self.open);
            Ok(Box::new(There { run, open }) as Box<dyn Rows>)
        });
        Ok(Some(Pieces {
            here: self.here.clone().map(|s| s as _),
            there: there.collect::<Result<_>>()?,
        }))
    }
}

fn settings(params: &[Datum], interrupt: Option<Arc<Interrupt>>) -> Settings {
    Settings {
        params: params.into(),
        style: Default::default(),
        now: None,
        session: None,
        budget: MemoryBudget::new(1 << 20),
        interrupt,
        helpers: None,
        watch: None,
        learns: None,
    }
}

fn gather(input: PhysicalPlan) -> PhysicalPlan {
    PhysicalPlan::Gather {
        input: Box::new(input),
    }
}

fn scan(filter: Option<Expr>) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: table(),
        projection: vec![0],
        filter,
    }
}

fn int(n: i64) -> Expr {
    Expr::Literal {
        value: Datum::Int8(n),
        ty: SqlType::INT8,
    }
}

fn op(op: BinaryOp, left: Expr, right: Expr) -> Expr {
    Expr::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

/// The values of the one column of `root`, in the order they came.
fn answer(
    source: Places3,
    (init, params): (Vec<InitValue>, &[Datum]),
    root: PhysicalPlan,
) -> Result<Vec<i64>> {
    let query = Arc::new(Ready::new(Query { init, root }));
    let mut run = Run::new(query, settings(params, None), Arc::new(source))?;
    let (mut out, mut all) = (Batch::empty(), Vec::new());
    while run.next(&mut out)? {
        all.extend((0..out.rows()).map(|i| match out.row(i)[..] {
            [Datum::Int8(n)] => n,
            _ => panic!("no int8"),
        }));
    }
    Ok(all)
}

fn three() -> Places3 {
    Places3 {
        here: Some(Arc::new(some(20, 2))),
        there: vec![Arc::new(some(0, 3)), Arc::new(some(10, 1))],
        ..Places3::default()
    }
}

#[test]
fn the_rows_of_every_place_come() {
    let all = answer(three(), (vec![], &[]), gather(scan(None)));
    assert_eq!(all, Ok(vec![20, 21, 0, 1, 2, 10]));
    let nobody_here = Places3 {
        here: None,
        ..three()
    };
    let all = answer(nobody_here, (vec![], &[]), gather(scan(None)));
    assert_eq!(all, Ok(vec![0, 1, 2, 10]));
    let together = Places3 {
        all: Some(some(5, 2)),
        ..three()
    };
    let all = answer(together, (vec![], &[]), gather(scan(None)));
    assert_eq!(all, Ok(vec![5, 6]));
}

#[test]
fn each_place_computes_what_stands_below() {
    let count = PhysicalPlan::HashAggregate {
        input: Box::new(scan(None)),
        group_by: vec![],
        aggs: vec![(AggExpr::new(AggFunc::CountStar, None), String::new())],
    };
    assert_eq!(
        answer(three(), (vec![], &[]), gather(count)),
        Ok(vec![2, 3, 1])
    );
}

#[test]
fn parameters_and_init_values_go_along() {
    let ty = SqlType::INT8;
    let above = op(BinaryOp::Gt, Expr::Column(0), Expr::Param { index: 1, ty });
    let below = op(
        BinaryOp::Lt,
        Expr::Column(0),
        Expr::InitRef { index: 0, ty },
    );
    let init = |e| vec![InitValue::Expr(e)];
    let root = gather(scan(Some(Expr::And(vec![above, below]))));
    let params = [Datum::Int8(1)];
    let all = answer(three(), (init(int(21)), &params), root.clone());
    assert_eq!(all, Ok(vec![20, 2, 10]));
    // One that fails is raised where a row asks for it.
    let three = || Places3 {
        all: Some(some(0, 3)),
        ..three()
    };
    let one = PhysicalPlan::Values {
        schema: vec![Field::new("", ty, true)],
        rows: vec![vec![int(1)], vec![int(2)]],
    };
    let init = vec![InitValue::Subquery(Box::new(one))];
    let e = answer(three(), (init, &params), root).unwrap_err();
    assert_eq!(e.state, SqlState::CardinalityViolation);
}

#[test]
fn an_error_of_another_place_is_the_querys() {
    let e = op(BinaryOp::Div, int(1), Expr::Column(0));
    let plan = PhysicalPlan::Project {
        input: Box::new(scan(None)),
        exprs: vec![(e, String::new())],
    };
    let e = answer(three(), (vec![], &[]), gather(plan)).unwrap_err();
    assert_eq!(e.state, SqlState::DivisionByZero);
}

/// Who wants no more rows drops the query, and with it what goes on elsewhere.
#[test]
fn the_other_places_end_with_the_query() {
    let (source, interrupt) = (three(), Arc::new(Interrupt::new()));
    let open = Arc::clone(&source.open);
    let query = Arc::new(Ready::new(Query {
        init: vec![],
        root: gather(scan(None)),
    }));
    let settings = settings(&[], Some(Arc::clone(&interrupt)));
    let mut run = Run::new(query, settings, Arc::new(source)).unwrap();
    let mut out = Batch::empty();
    assert_eq!(open.load(SeqCst), 0);
    assert_eq!(run.next(&mut out), Ok(true));
    assert_eq!((open.load(SeqCst), out.rows()), (2, 2));
    // The one that is read to its end is gone then.
    assert_eq!(run.next(&mut out), Ok(true));
    assert_eq!((open.load(SeqCst), out.rows()), (2, 3));
    assert_eq!(run.next(&mut out), Ok(true));
    assert_eq!((open.load(SeqCst), out.rows()), (1, 1));
    interrupt.set(Reason::Cancel);
    let e = run.next(&mut out).unwrap_err();
    assert_eq!(e.state, SqlState::QueryCanceled);
    drop(run);
    assert_eq!(open.load(SeqCst), 0);
}

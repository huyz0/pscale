//! A query read a batch at a time: suspended, moved between threads,
//! interrupted.

use std::sync::Arc;

use crate::batch::{BATCH_ROWS, Batch};
use crate::error::Result;
use crate::expr::{BinaryOp, Expr};
use crate::interrupt::{Interrupt, Reason};
use crate::memory::MemoryBudget;
use crate::ops::{KeyEnd, Ready, RowCursor, Run, Settings, TableSource};
use crate::plan::{IndexRef, InitValue, JoinKind, PhysicalPlan, Query, SortKey, TableRef};
use crate::row::encode;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

const ROWS: i64 = 3 * BATCH_ROWS as i64;

fn table() -> TableRef {
    TableRef {
        alias: None,
        id: 1,
        name: "t".into(),
        columns: vec![Field::new("a", SqlType::INT8, false)],
        primary_key: vec![0],
        short: None,
        scan: 0,
        heap: 0,
    }
}

pub(super) fn scan(filter: Option<Expr>) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: table(),
        projection: vec![0],
        filter,
    }
}

pub(super) struct Session {
    interrupt: Arc<Interrupt>,
    budget: MemoryBudget,
}

pub(super) fn run(init: Vec<InitValue>, root: PhysicalPlan, params: &[Datum]) -> (Run, Session) {
    let mut src = MemSource::new();
    let rows: Vec<_> = (0..ROWS).map(|i| vec![Datum::Int8(i)]).collect();
    src.insert(&table(), &rows).unwrap();
    let s = Session {
        interrupt: Arc::default(),
        budget: MemoryBudget::new(1 << 20),
    };
    let settings = Settings {
        params: params.into(),
        style: Default::default(),
        now: None,
        session: None,
        budget: s.budget.clone(),
        interrupt: Some(Arc::clone(&s.interrupt)),
        helpers: None,
        watch: None,
        learns: None,
    };
    let r = Run::new(
        Arc::new(Ready::new(Query { init, root })),
        settings,
        Arc::new(src),
    )
    .unwrap();
    (r, s)
}

fn int8(v: i64) -> Expr {
    Expr::lit(Datum::Int8(v))
}

#[test]
fn a_run_goes_on_where_it_stopped() {
    // a >= (select max of one row) + $1
    let sub = InitValue::Subquery(Box::new(scan(Some(bin(
        BinaryOp::Eq,
        Expr::col(0),
        int8(5),
    )))));
    let from = bin(
        BinaryOp::Add,
        Expr::InitRef {
            index: 0,
            ty: SqlType::INT8,
        },
        Expr::Param {
            index: 1,
            ty: SqlType::INT8,
        },
    );
    let filter = bin(BinaryOp::Ge, Expr::col(0), from);
    let (mut r, s) = run(vec![sub], scan(Some(filter)), &[Datum::Int8(2)]);
    assert_eq!(r.schema().len(), 1);
    let mut b = Batch::empty();
    assert!(r.next(&mut b).unwrap());
    assert_eq!(b.row(0), [Datum::Int8(7)]);
    let mut got = b.rows();
    // It borrows nothing, so another thread may go on with it.
    let mut r = sendable(r);
    while r.next(&mut b).unwrap() {
        got += b.rows();
    }
    assert!(!r.next(&mut b).unwrap(), "the end stays the end");
    drop(r);
    assert_eq!(got as i64, ROWS - 7);
    assert_eq!(s.budget.used(), 0);
}

fn next_after(s: &Session, r: &mut Run, reason: Reason) -> Result<bool> {
    s.interrupt.set(reason);
    r.next(&mut Batch::empty())
}

#[test]
fn an_interrupt_stops_every_kind_of_source() {
    let sort = PhysicalPlan::Sort {
        input: Box::new(scan(None)),
        keys: vec![SortKey::desc(Expr::col(0))],
    };
    let cross = |right| PhysicalPlan::NestedLoopJoin {
        left: Box::new(scan(None)),
        right: Box::new(right),
        kind: JoinKind::Inner,
        predicate: None,
    };
    let groups = PhysicalPlan::HashAggregate {
        input: Box::new(scan(None)),
        group_by: vec![(Expr::col(0), "a".into())],
        aggs: vec![],
    };
    for plan in [scan(None), sort, cross(scan(None)), groups] {
        let (mut r, s) = run(vec![], plan, &[]);
        assert!(r.next(&mut Batch::empty()).unwrap());
        let e = next_after(&s, &mut r, Reason::Cancel).unwrap_err();
        assert_eq!(e.state.code(), "57014");
        assert_eq!(e.message, "canceling statement due to user request");
    }
}

/// `t`, whose cursors ask for a stop once they have given `after` rows.
struct Cancels {
    interrupt: Arc<Interrupt>,
    after: usize,
}

struct Cancelling {
    interrupt: Arc<Interrupt>,
    after: usize,
    given: usize,
    row: Vec<u8>,
}

impl RowCursor for Cancelling {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        if self.given == self.after {
            self.interrupt.set(Reason::Cancel);
        }
        assert!(self.given < self.after + 2 * BATCH_ROWS, "nobody looks");
        self.given += 1;
        self.row.clear();
        let v = [Datum::Int8(self.given as i64)];
        encode(&v, &table().columns, &mut self.row)?;
        Ok(Some(&self.row))
    }
}

impl TableSource for Cancels {
    fn scan(&self, _: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        Ok(Box::new(Cancelling {
            interrupt: Arc::clone(&self.interrupt),
            after: self.after,
            given: 0,
            row: Vec::new(),
        }))
    }

    fn get(&self, _: &TableRef, _: &[Datum], _: &mut Vec<u8>) -> Result<bool> {
        unreachable!("not in these plans")
    }

    fn range(
        &self,
        _: &TableRef,
        _: &IndexRef,
        _: Option<KeyEnd<'_>>,
        _: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        unreachable!("not in these plans")
    }
}

#[test]
fn an_interrupt_stops_an_operator_that_is_still_reading() {
    let endless = || Box::new(scan(None));
    let one = || {
        Box::new(PhysicalPlan::Values {
            schema: vec![Field::new("x", SqlType::INT8, false)],
            rows: vec![vec![int8(1)]],
        })
    };
    let plans = [
        PhysicalPlan::Sort {
            input: endless(),
            keys: vec![SortKey::asc(Expr::col(0))],
        },
        PhysicalPlan::HashAggregate {
            input: endless(),
            group_by: vec![],
            aggs: vec![],
        },
        PhysicalPlan::NestedLoopJoin {
            left: one(),
            right: endless(),
            kind: JoinKind::Inner,
            predicate: None,
        },
    ];
    for root in plans {
        let interrupt: Arc<Interrupt> = Arc::default();
        let settings = Settings {
            params: Arc::default(),
            style: Default::default(),
            now: None,
            session: None,
            budget: MemoryBudget::new(1 << 30),
            interrupt: Some(Arc::clone(&interrupt)),
            helpers: None,
            watch: None,
            learns: None,
        };
        let source = Cancels {
            interrupt,
            after: 3 * BATCH_ROWS,
        };
        let q = Arc::new(Ready::new(Query { init: vec![], root }));
        let mut r = Run::new(q, settings, Arc::new(source)).unwrap();
        let e = r.next(&mut Batch::empty()).unwrap_err();
        assert_eq!(e.state.code(), "57014");
    }
}

/// A semi join whose condition no pair meets tries every one of a batch's pairs in one call.
#[test]
fn an_interrupt_stops_a_semi_join_between_its_tries() {
    let plan = PhysicalPlan::NestedLoopJoin {
        left: Box::new(scan(None)),
        right: Box::new(scan(None)),
        kind: JoinKind::Semi,
        predicate: Some(bin(
            BinaryOp::Lt,
            bin(BinaryOp::Add, Expr::col(0), Expr::col(1)),
            int8(0),
        )),
    };
    let (mut r, s) = run(vec![], plan, &[]);
    let stop = Arc::clone(&s.interrupt);
    // The pairs of one left batch take far longer than this.
    let asked = std::sync::Barrier::new(2);
    std::thread::scope(|t| {
        t.spawn(|| {
            asked.wait();
            std::thread::sleep(std::time::Duration::from_millis(20));
            stop.set(Reason::Cancel);
        });
        asked.wait();
        let e = r.next(&mut Batch::empty()).unwrap_err();
        assert_eq!(e.state.code(), "57014");
    });
}

#[test]
fn a_shutdown_outlives_the_statement() {
    let i = Interrupt::new();
    assert_eq!((i.get(), i.check()), (None, Ok(())));
    i.set(Reason::Timeout);
    let e = i.check().unwrap_err();
    assert_eq!(e.state.code(), "57014");
    assert_eq!(e.message, "canceling statement due to statement timeout");
    i.clear();
    assert_eq!(i.check(), Ok(()));
    i.set(Reason::Shutdown);
    i.set(Reason::Cancel);
    i.clear();
    let e = i.check().unwrap_err();
    assert_eq!(e.state.code(), "57P01");
}

fn bin(op: BinaryOp, l: Expr, r: Expr) -> Expr {
    l.binary(op, r)
}

fn sendable<T: Send + 'static>(t: T) -> T {
    t
}

/// A plan is checked at its first run and the outcome kept: the next runs answer, or fail, alike.
#[test]
fn a_ready_plan_runs_again_and_again() {
    let settings = || Settings {
        params: Arc::new([]),
        style: Default::default(),
        now: None,
        session: None,
        budget: MemoryBudget::new(1 << 20),
        interrupt: None,
        helpers: None,
        watch: None,
        learns: None,
    };
    let query = |root| {
        let init = vec![];
        Arc::new(Ready::new(Query { init, root }))
    };
    let rows = |e| PhysicalPlan::Values {
        schema: vec![Field::new("x", e, true)],
        rows: vec![vec![int8(3)]],
    };
    let good = query(rows(SqlType::INT8));
    let bad = query(rows(SqlType::TEXT));
    let source = Arc::new(MemSource::new());
    for _ in 0..2 {
        let mut r = Run::new(Arc::clone(&good), settings(), source.clone()).unwrap();
        let mut b = Batch::empty();
        assert!(r.next(&mut b).unwrap());
        assert_eq!(b.row(0), [Datum::Int8(3)]);
        let e = Run::new(Arc::clone(&bad), settings(), source.clone()).err();
        assert_eq!(e.unwrap().state.code(), "42804");
    }
}

/// Values that do not fit in the query's memory a batch at a time come in
/// pieces: every row, in order, and an error where Postgres raises it.
#[test]
fn a_batch_too_large_for_the_budget_is_split() {
    let n = 1_000i64;
    let input = PhysicalPlan::Values {
        schema: vec![Field::new("x", SqlType::INT8, true)],
        rows: (0..n).map(|i| vec![int8(i)]).collect(),
    };
    let wide = |width| {
        Expr::col(0)
            .cast(SqlType::TEXT)
            .cast(SqlType::bpchar(width))
    };
    let project = |e: Expr| PhysicalPlan::Project {
        input: Box::new(input.clone()),
        exprs: vec![(Expr::col(0), "x".into()), (e, "w".into())],
    };
    let run = |root, budget: &MemoryBudget| {
        let settings = Settings {
            params: Arc::new([]),
            style: Default::default(),
            now: None,
            session: None,
            budget: budget.clone(),
            interrupt: None,
            helpers: None,
            watch: None,
            learns: None,
        };
        let q = Arc::new(Ready::new(Query { init: vec![], root }));
        let mut r = Run::new(q, settings, Arc::new(MemSource::new())).unwrap();
        let (mut b, mut seen) = (Batch::empty(), Vec::new());
        loop {
            match r.next(&mut b) {
                Ok(true) => seen.extend((0..b.rows()).map(|i| b.row(i))),
                Ok(false) => return (seen, None),
                Err(e) => return (seen, Some(e.state.code().to_string())),
            }
        }
    };
    let budget = MemoryBudget::new(4 << 20);
    let check = |rows: Vec<Vec<Datum>>, n: i64| {
        assert_eq!(rows.len() as i64, n);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row[0], Datum::Int8(i as i64));
            assert_eq!(row[1], Datum::Bpchar(format!("{i:<20000}").into()));
        }
    };
    let (rows, e) = run(project(wide(20_000)), &budget);
    assert_eq!(e, None);
    check(rows, n);
    assert_eq!(budget.used(), 0);

    // Row 700 divides by zero; the rows before it come first.
    let zero = Expr::col(0).binary(BinaryOp::Sub, Expr::lit(Datum::Int8(700)));
    let one = Expr::lit(Datum::Int8(1)).binary(BinaryOp::Div, zero);
    let raises = Expr::Case {
        operand: None,
        whens: vec![(
            one.binary(BinaryOp::Gt, Expr::lit(Datum::Int8(5))),
            Expr::null(SqlType::bpchar(20_000)),
        )],
        otherwise: Some(Box::new(wide(20_000))),
    };
    let (rows, e) = run(project(raises), &budget);
    assert_eq!(e.as_deref(), Some("22012"));
    check(rows, 700);

    // One value larger than the budget never fits.
    let (rows, e) = run(project(wide(5 << 20)), &budget);
    assert_eq!((rows.len(), e.as_deref()), (0, Some("53200")));

    // The first of two columns fits, and leaves no room for the second.
    let two = PhysicalPlan::Project {
        input: Box::new(PhysicalPlan::Limit {
            input: Box::new(input.clone()),
            limit: Some(Expr::lit(Datum::Int8(12))),
            offset: None,
        }),
        exprs: ["x", "w", "v"]
            .iter()
            .map(|n| {
                (
                    if *n == "x" {
                        Expr::col(0)
                    } else {
                        wide(300_000)
                    },
                    n.to_string(),
                )
            })
            .collect(),
    };
    let (rows, e) = run(two, &budget);
    assert_eq!((rows.len(), e), (12, None));
    for (i, row) in rows.iter().enumerate() {
        let mut w = i.to_string();
        w.extend(std::iter::repeat_n(' ', 300_000 - w.len()));
        let w = Datum::Bpchar(w.into());
        assert!(
            row[0] == Datum::Int8(i as i64) && row[1] == w && row[2] == w,
            "{i}"
        );
    }

    let filter = |width| PhysicalPlan::Filter {
        input: Box::new(input.clone()),
        predicate: wide(width).binary(BinaryOp::Eq, Expr::lit(Datum::Bpchar("999".into()))),
    };
    let (rows, e) = run(filter(20_000), &budget);
    assert_eq!((rows, e), (vec![vec![Datum::Int8(999)]], None));
    let (rows, e) = run(filter(5 << 20), &budget);
    assert_eq!((rows.len(), e.as_deref()), (0, Some("53200")));
}

/// A probe batch's large keys are free before the next batch's.
#[test]
fn large_join_keys_are_held_for_one_batch() {
    let key = SqlType::bpchar(400);
    let value = |s: &str| vec![Expr::lit(Datum::Text(s.into()))];
    let plan = PhysicalPlan::HashJoin {
        left: Box::new(scan(None)),
        right: Box::new(PhysicalPlan::Values {
            schema: vec![Field::new("k", SqlType::TEXT, true)],
            rows: vec![value("5"), value("6000")],
        }),
        kind: JoinKind::Inner,
        keys: vec![(
            Expr::col(0).cast(SqlType::TEXT).cast(key),
            Expr::col(0).cast(key),
        )],
        residual: None,
    };
    let (mut r, _s) = run(vec![], plan, &[]);
    let (mut b, mut seen) = (Batch::empty(), Vec::new());
    while r.next(&mut b).unwrap() {
        seen.extend((0..b.rows()).map(|i| b.row(i)[0].clone()));
    }
    assert_eq!(seen, [Datum::Int8(5), Datum::Int8(6000)]);
}

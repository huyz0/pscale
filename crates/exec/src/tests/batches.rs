//! Operators hand out batches of at most `BATCH_ROWS` rows, every row
//! once, in order, however many rows they hold.

use super::ops::{show, table};
use crate::batch::{BATCH_ROWS, Batch, Column};
use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Context, build};
use crate::plan::{JoinKind, PhysicalPlan};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

/// Every batch's rows, checking each batch's size.
fn drain(plan: &PhysicalPlan, src: &MemSource) -> Vec<Vec<Datum>> {
    let cx = Context {
        env: Env::default(),
        source: src,
        interrupt: None,
    };
    let mut op = build(plan, &MemoryBudget::new(1 << 30)).unwrap();
    let mut out = Batch::empty();
    let mut rows = Vec::new();
    while op.next(&cx, &mut out).unwrap() {
        assert!(out.len <= BATCH_ROWS, "a batch of {} rows", out.len);
        out.live().for_each(|i| rows.push(out.row(i)));
    }
    rows
}

#[test]
fn values_and_groups_come_out_in_batches_of_at_most_batch_rows() {
    let n = 2 * BATCH_ROWS as i64 + 5;
    let values = PhysicalPlan::Values {
        schema: vec![Field::new("x", SqlType::INT8, false)],
        rows: (0..n).map(|i| vec![Expr::lit(Datum::Int8(i))]).collect(),
    };
    let src = MemSource::new();
    let want: Vec<Vec<Datum>> = (0..n).map(|i| vec![Datum::Int8(i)]).collect();
    assert_eq!(show(&drain(&values, &src)), show(&want));
    let t = table(vec![Field::new("x", SqlType::INT8, false)]);
    let mut src = MemSource::new();
    src.insert(&t, &want).unwrap();
    let groups = PhysicalPlan::HashAggregate {
        input: Box::new(PhysicalPlan::SeqScan {
            table: t,
            projection: vec![0],
            filter: None,
        }),
        group_by: vec![(Expr::col(0), "x".into())],
        aggs: vec![(AggExpr::new(AggFunc::CountStar, None), "n".into())],
    };
    let mut got = drain(&groups, &src);
    got.sort_by_key(|r| match r[0] {
        Datum::Int8(x) => x,
        _ => unreachable!(),
    });
    let want: Vec<Vec<Datum>> = (0..n)
        .map(|i| vec![Datum::Int8(i), Datum::Int8(1)])
        .collect();
    assert_eq!(show(&got), show(&want));
}

/// An operator reports the schema its plan node types.
#[test]
fn operators_report_their_plans_schema() {
    let values = PhysicalPlan::Values {
        schema: vec![
            Field::new("x", SqlType::INT8, false),
            Field::new("s", SqlType::TEXT, true),
        ],
        rows: vec![vec![Expr::lit(Datum::Int8(1)), Expr::null(SqlType::TEXT)]],
    };
    let limit = PhysicalPlan::Limit {
        input: Box::new(values.clone()),
        limit: Some(Expr::lit(Datum::Int8(1))),
        offset: None,
    };
    let sort = PhysicalPlan::Sort {
        input: Box::new(values.clone()),
        keys: vec![],
    };
    for plan in [values, limit, sort] {
        let op = build(&plan, &MemoryBudget::new(1 << 20)).unwrap();
        assert_eq!(op.schema()[..], plan.schema().unwrap()[..], "{plan:?}");
    }
}

/// Postgres evaluates a select list row by row, so the first row that
/// fails names the error, though the batch's first failing expression is
/// a later row's: `SELECT 1 / (x - 10), x * 3074457345618258603` raises
/// 22003 at x = 3, not 22012 at x = 10.
#[test]
fn the_first_failing_row_names_a_projections_error() {
    let t = table(vec![Field::new("x", SqlType::INT8, false)]);
    let rows: Vec<Vec<Datum>> = (0..20).map(|i| vec![Datum::Int8(i)]).collect();
    let mut src = MemSource::new();
    src.insert(&t, &rows).unwrap();
    let x = || Expr::col(0);
    let plan = PhysicalPlan::Project {
        input: Box::new(PhysicalPlan::SeqScan {
            table: t,
            projection: vec![0],
            filter: None,
        }),
        exprs: vec![
            (
                Expr::lit(Datum::Int8(1)).binary(
                    BinaryOp::Div,
                    x().binary(BinaryOp::Sub, Expr::lit(Datum::Int8(10))),
                ),
                "a".into(),
            ),
            (
                x().binary(
                    BinaryOp::Mul,
                    Expr::lit(Datum::Int8(3_074_457_345_618_258_603)),
                ),
                "b".into(),
            ),
        ],
    };
    let err = super::ops::run(&plan, &src, &MemoryBudget::new(1 << 20)).unwrap_err();
    assert_eq!(err.state, crate::error::SqlState::NumericValueOutOfRange);
}

/// A key that matches thousands of rows on each side gives pairs in
/// batches of at most `BATCH_ROWS`, every pair once.
#[test]
fn join_pairs_come_out_in_batches_of_at_most_batch_rows() {
    use crate::plan::JoinKind;
    let field = || vec![Field::new("k", SqlType::INT8, false)];
    let l = table(field());
    let r = crate::plan::TableRef {
        id: 8,
        ..table(field())
    };
    let mut src = MemSource::new();
    src.insert(&l, &vec![vec![Datum::Int8(0)]; 3]).unwrap();
    src.insert(&r, &vec![vec![Datum::Int8(0)]; 3 * BATCH_ROWS + 1])
        .unwrap();
    let scan = |t: &crate::plan::TableRef| PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: vec![0],
        filter: None,
    };
    let hash = PhysicalPlan::HashJoin {
        left: Box::new(scan(&l)),
        right: Box::new(scan(&r)),
        kind: JoinKind::Inner,
        keys: vec![(Expr::col(0), Expr::col(0))],
        residual: None,
    };
    let nested = PhysicalPlan::NestedLoopJoin {
        left: Box::new(scan(&l)),
        right: Box::new(scan(&r)),
        kind: JoinKind::Inner,
        predicate: Some(Expr::col(0).binary(BinaryOp::Eq, Expr::col(1))),
    };
    for plan in [hash, nested] {
        let got = drain(&plan, &src);
        assert_eq!(got.len(), 3 * (3 * BATCH_ROWS + 1), "{plan:?}");
    }
    // Left rows no right row matches, null-extended or kept by an anti
    // join, come out in batches of at most `BATCH_ROWS` too.
    let mut src = MemSource::new();
    let many: Vec<Vec<Datum>> = (1..=2 * BATCH_ROWS as i64 + 5)
        .map(|i| vec![Datum::Int8(i)])
        .collect();
    src.insert(&l, &many).unwrap();
    src.insert(&r, &[vec![Datum::Int8(0)]]).unwrap();
    for kind in [JoinKind::Left, JoinKind::Anti] {
        let plan = PhysicalPlan::HashJoin {
            left: Box::new(scan(&l)),
            right: Box::new(scan(&r)),
            kind,
            keys: vec![(Expr::col(0), Expr::col(0))],
            residual: None,
        };
        assert_eq!(drain(&plan, &src).len(), many.len(), "{kind:?}");
    }
}

/// A probe gives a batch for each it reads, an empty one if nothing in it matched: a helper leaves
/// only between batches. One that gave rows gives no empty one more.
#[test]
fn a_probe_without_matches_gives_a_batch_all_the_same() {
    let n = 5 * BATCH_ROWS as i64;
    let schema = vec![Field::new("x", SqlType::INT8, false)];
    let t = table(schema.clone());
    let mut src = MemSource::new();
    let rows: Vec<Vec<Datum>> = (0..n).map(|i| vec![Datum::Int8(i)]).collect();
    src.insert(&t, &rows).unwrap();
    let batches = |kind, other: i64| {
        let left = PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: vec![0],
            filter: None,
        };
        let right = PhysicalPlan::Values {
            schema: schema.clone(),
            rows: vec![vec![Expr::lit(Datum::Int8(other))]],
        };
        let plan = PhysicalPlan::HashJoin {
            left: Box::new(left),
            right: Box::new(right),
            kind,
            keys: vec![(Expr::col(0), Expr::col(0))],
            residual: None,
        };
        let cx = Context {
            env: Env::default(),
            source: &src,
            interrupt: None,
        };
        let mut op = build(&plan, &MemoryBudget::new(1 << 30)).unwrap();
        let mut out = Batch::empty();
        let mut sizes = Vec::new();
        while op.next(&cx, &mut out).unwrap() {
            sizes.push(out.rows());
        }
        sizes
    };
    assert_eq!(batches(JoinKind::Inner, -1), [0; 5]);
    assert_eq!(batches(JoinKind::Inner, 0), [1, 0, 0, 0, 0]);
    assert_eq!(batches(JoinKind::Left, -1), [BATCH_ROWS; 5]);
}

#[test]
fn a_row_is_read_into_room_kept_with_null_for_what_nobody_needs() {
    let schema = [0, 1].map(|i| Field::new(format!("c{i}"), SqlType::INT8, true));
    let mut cols = schema.map(|f| Column::with_capacity(f.ty, 3).unwrap());
    for i in 0..3 {
        cols[0].push(&Datum::Int8(i)).unwrap();
        cols[1].push(&Datum::Int8(10 + i)).unwrap();
    }
    let mut batch = Batch::new(cols.into(), 3);
    batch.sel = Some(vec![0, 2]);
    let mut row = vec![Datum::Bool(true); 5];
    batch.row_into(1, |_| true, &mut row);
    assert_eq!(row, batch.row(1));
    assert_eq!(row, [Datum::Int8(2), Datum::Int8(12)]);
    batch.row_into(0, |c| c == 1, &mut row);
    assert_eq!(row, [Datum::Null, Datum::Int8(10)]);
}

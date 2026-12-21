//! `HashJoin` and `NestedLoopJoin` against a nested-loop model over rows
//! (AC-67, AC-82): every kind, keys of several types drawn from a small
//! domain with nulls (`NaN = NaN`, `-0 = 0`, `1.0 = 1.00`, null never
//! equal), with and without a residual, the hash cut to two bits so every
//! chain collides, and inputs past several output batches.

use super::ops::table;
use crate::error::Result;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Access, Context, Join, Scan, collect};
use crate::plan::{JoinKind, PhysicalPlan, TableRef};
use crate::scalar::eval::{Env, eval_row};
use crate::scalar::ops;
use crate::testgen::Rng;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

const KINDS: [JoinKind; 4] = [
    JoinKind::Inner,
    JoinKind::Left,
    JoinKind::Semi,
    JoinKind::Anti,
];

fn key(rng: &mut Rng, ty: SqlType) -> Datum {
    if rng.chance(8) {
        return Datum::Null;
    }
    let i = rng.below(6) as i64;
    match ty {
        SqlType::INT8 => Datum::Int8(i),
        SqlType::FLOAT8 => Datum::Float8(rng.pick(&[0.0, -0.0, f64::NAN, 1.5, f64::INFINITY, 2.0])),
        SqlType::TEXT => Datum::Text(["", "a", "ab", "b", "a ", "é"][i as usize].into()),
        _ => ops::parse(
            ["1.0", "1.00", "0", "-0.5", "2", "1e3"][i as usize],
            SqlType::NUMERIC,
            &Env::default(),
        )
        .unwrap(),
    }
}

fn side(rng: &mut Rng, id: u64, ty: SqlType, n: usize) -> (TableRef, Vec<Vec<Datum>>) {
    let mut t = table(vec![
        Field::new("k", ty, true),
        Field::new("v", SqlType::INT8, true),
    ]);
    t.id = id;
    let rows = (0..n)
        .map(|_| vec![key(rng, ty), Datum::Int8(rng.below(10) as i64)])
        .collect();
    (t, rows)
}

/// Postgres's `=` on join keys: null never matches.
fn key_eq(a: &Datum, b: &Datum) -> bool {
    match (a, b) {
        (Datum::Null, _) | (_, Datum::Null) => false,
        (Datum::Float8(x), Datum::Float8(y)) => x == y || (x.is_nan() && y.is_nan()),
        _ => ops::cmp(a, b).is_eq(),
    }
}

fn model(
    kind: JoinKind,
    l: &[Vec<Datum>],
    r: &[Vec<Datum>],
    residual: Option<&Expr>,
) -> Result<Vec<Vec<Datum>>> {
    let mut out = Vec::new();
    for lr in l {
        let mut hit = false;
        for rr in r {
            if !key_eq(&lr[0], &rr[0]) {
                continue;
            }
            let both: Vec<Datum> = lr.iter().chain(rr).cloned().collect();
            let keep = match residual {
                Some(f) => eval_row(f, &both, &Env::default())? == Datum::Bool(true),
                None => true,
            };
            if keep {
                hit = true;
                if matches!(kind, JoinKind::Inner | JoinKind::Left) {
                    out.push(both);
                }
            }
        }
        match kind {
            JoinKind::Left if !hit => {
                out.push(
                    lr.iter()
                        .cloned()
                        .chain([Datum::Null, Datum::Null])
                        .collect(),
                );
            }
            JoinKind::Semi if hit => out.push(lr.clone()),
            JoinKind::Anti if !hit => out.push(lr.clone()),
            _ => {}
        }
    }
    Ok(out)
}

fn sorted(mut rows: Vec<Vec<Datum>>) -> Vec<String> {
    let mut s: Vec<String> = rows.drain(..).map(|r| format!("{r:?}")).collect();
    s.sort();
    s
}

fn scan(t: &TableRef) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: vec![0, 1],
        filter: None,
    }
}

#[test]
fn joins_equal_the_nested_loop_model() {
    for seed in 0..160 {
        let mut rng = Rng::new(seed);
        let ty = rng.pick(&[
            SqlType::INT8,
            SqlType::FLOAT8,
            SqlType::TEXT,
            SqlType::NUMERIC,
        ]);
        let big = seed % 16 == 0;
        let (ln, rn) = if big {
            (2_500, 40)
        } else {
            (rng.below(40) as usize, rng.below(40) as usize)
        };
        let (lt, lrows) = side(&mut rng, 1, ty, ln);
        let (rt, rrows) = side(&mut rng, 2, ty, rn);
        let mut src = MemSource::new();
        src.insert(&lt, &lrows).unwrap();
        src.insert(&rt, &rrows).unwrap();
        // l.v < r.v, or l.v + r.v <> 7
        let residual = match rng.below(3) {
            0 => None,
            1 => Some(Expr::col(1).binary(BinaryOp::Lt, Expr::col(3))),
            _ => Some(
                Expr::col(1)
                    .binary(BinaryOp::Add, Expr::col(3))
                    .binary(BinaryOp::Ne, Expr::lit(Datum::Int8(7))),
            ),
        };
        for kind in KINDS {
            let want = sorted(model(kind, &lrows, &rrows, residual.as_ref()).unwrap());
            let hash = PhysicalPlan::HashJoin {
                left: Box::new(scan(&lt)),
                right: Box::new(scan(&rt)),
                kind,
                keys: vec![(Expr::col(0), Expr::col(0))],
                residual: residual.clone(),
            };
            let on = Expr::col(0).binary(BinaryOp::Eq, Expr::col(2));
            let nested = PhysicalPlan::NestedLoopJoin {
                left: Box::new(scan(&lt)),
                right: Box::new(scan(&rt)),
                kind,
                predicate: Some(match &residual {
                    Some(f) => Expr::And(vec![on, f.clone()]),
                    None => on,
                }),
            };
            let budget = MemoryBudget::new(1 << 26);
            let cx = Context {
                env: Env::default(),
                source: &src,
                interrupt: None,
            };
            for (name, plan) in [("hash", &hash), ("nested", &nested)] {
                let mut op = crate::ops::build(plan, &budget).unwrap();
                let got = sorted(collect(op.as_mut(), &cx).unwrap());
                assert_eq!(got, want, "seed {seed} {kind:?} {name} {ty}");
            }
            let colliding = Join::new(
                Box::new(Scan::new(
                    lt.clone(),
                    Access::All,
                    vec![0, 1],
                    None,
                    hash.children()[0].schema().unwrap(),
                )),
                Box::new(Scan::new(
                    rt.clone(),
                    Access::All,
                    vec![0, 1],
                    None,
                    hash.children()[1].schema().unwrap(),
                )),
                kind,
                vec![(Expr::col(0), Expr::col(0))],
                residual.clone(),
                hash.schema().unwrap(),
                &budget,
            )
            .with_hash_mask(3);
            let mut op: Box<dyn crate::ops::Operator> = Box::new(colliding);
            let got = sorted(collect(op.as_mut(), &cx).unwrap());
            assert_eq!(got, want, "seed {seed} {kind:?} colliding {ty}");
        }
    }
}

/// `select * from l where exists (select 1 from r where r.k = l.k and
/// 10 / r.v > l.k)` over `l = {1}`: Postgres 17 tries the newest right row
/// of a hash bucket first and stops at the first kept one, so
/// `r = {(1,5),(1,0)}` divides by zero and `r = {(1,0),(1,5)}` returns 1.
#[test]
fn a_semi_join_stops_at_its_first_kept_pair() {
    let budget = MemoryBudget::new(1 << 20);
    for (right, want) in [([5, 0], None), ([0, 5], Some(1))] {
        let mut l = table(vec![Field::new("k", SqlType::INT8, true)]);
        l.id = 1;
        let mut r = table(vec![
            Field::new("k", SqlType::INT8, true),
            Field::new("v", SqlType::INT8, true),
        ]);
        r.id = 2;
        let mut src = MemSource::new();
        src.insert(&l, &[vec![Datum::Int8(1)]]).unwrap();
        let rows: Vec<Vec<Datum>> = right
            .iter()
            .map(|&v| vec![Datum::Int8(1), Datum::Int8(v)])
            .collect();
        src.insert(&r, &rows).unwrap();
        let plan = PhysicalPlan::HashJoin {
            left: Box::new(PhysicalPlan::SeqScan {
                table: l,
                projection: vec![0],
                filter: None,
            }),
            right: Box::new(scan(&r)),
            kind: JoinKind::Semi,
            keys: vec![(Expr::col(0), Expr::col(0))],
            residual: Some(
                Expr::lit(Datum::Int8(10))
                    .binary(BinaryOp::Div, Expr::col(2))
                    .binary(BinaryOp::Gt, Expr::col(0)),
            ),
        };
        let cx = Context {
            env: Env::default(),
            source: &src,
            interrupt: None,
        };
        let mut op = crate::ops::build(&plan, &budget).unwrap();
        let got = collect(op.as_mut(), &cx);
        match want {
            None => assert_eq!(
                got.unwrap_err().state,
                crate::error::SqlState::DivisionByZero
            ),
            Some(k) => assert_eq!(got.unwrap(), vec![vec![Datum::Int8(k)]]),
        }
    }
}

/// A right side past the budget fails with `53200` while it is read.
#[test]
fn a_join_build_past_its_budget_is_refused() {
    let mut rng = Rng::new(7);
    let (lt, lrows) = side(&mut rng, 1, SqlType::INT8, 10);
    let (rt, rrows) = side(&mut rng, 2, SqlType::INT8, 50_000);
    let mut src = MemSource::new();
    src.insert(&lt, &lrows).unwrap();
    src.insert(&rt, &rrows).unwrap();
    let plan = PhysicalPlan::HashJoin {
        left: Box::new(scan(&lt)),
        right: Box::new(scan(&rt)),
        kind: JoinKind::Inner,
        keys: vec![(Expr::col(0), Expr::col(0))],
        residual: None,
    };
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    for (limit, ok) in [(256 * 1024, false), (64 << 20, true)] {
        let budget = MemoryBudget::new(limit);
        let r = crate::ops::build(&plan, &budget).and_then(|mut op| collect(op.as_mut(), &cx));
        match ok {
            true => assert!(r.is_ok()),
            false => assert_eq!(r.unwrap_err().state, crate::error::SqlState::OutOfMemory),
        }
        assert_eq!(budget.used(), 0, "the build is returned when the join ends");
    }
}

/// Postgres's `ExecHashJoin` reads neither side needlessly: an empty left
/// side leaves the right unread (its key, `1 / 0`, never raises), and an
/// empty right side ends an inner or semi join after the first left batch,
/// before its keys are evaluated.
#[test]
fn an_empty_side_leaves_the_other_unread() {
    let mut rng = Rng::new(3);
    let (full, rows) = side(&mut rng, 1, SqlType::INT8, 20);
    let (empty, _) = side(&mut rng, 2, SqlType::INT8, 0);
    let mut src = MemSource::new();
    src.insert(&full, &rows).unwrap();
    src.insert(&empty, &[]).unwrap();
    let raising = Expr::lit(Datum::Int8(1)).binary(BinaryOp::Div, Expr::lit(Datum::Int8(0)));
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let budget = MemoryBudget::new(1 << 20);
    let run = |left: &TableRef, right: &TableRef, kind, lkey: Expr, rkey: Expr| {
        let plan = PhysicalPlan::HashJoin {
            left: Box::new(scan(left)),
            right: Box::new(scan(right)),
            kind,
            keys: vec![(lkey, rkey)],
            residual: None,
        };
        crate::ops::build(&plan, &budget).and_then(|mut op| collect(op.as_mut(), &cx))
    };
    for kind in KINDS {
        assert_eq!(
            run(&empty, &full, kind, Expr::col(0), raising.clone()).unwrap(),
            Vec::<Vec<Datum>>::new()
        );
    }
    for kind in [JoinKind::Inner, JoinKind::Semi] {
        assert_eq!(
            run(&full, &empty, kind, raising.clone(), Expr::col(0)).unwrap(),
            Vec::<Vec<Datum>>::new()
        );
    }
    for kind in [JoinKind::Left, JoinKind::Anti] {
        assert_eq!(
            run(&full, &empty, kind, raising.clone(), Expr::col(0))
                .unwrap_err()
                .state,
            crate::error::SqlState::DivisionByZero
        );
    }
}

/// A nested loop reads its whole left side even when the right is empty,
/// as `ExecNestLoop` does: a left row past the first batch that raises
/// (`1 / (a - 2500)`) raises, where a hash join stops after the first.
#[test]
fn a_nested_loop_reads_its_left_side_whole() {
    let mut l = table(vec![Field::new("a", SqlType::INT8, false)]);
    l.id = 1;
    let mut e = table(vec![Field::new("b", SqlType::INT8, true)]);
    e.id = 2;
    let mut src = MemSource::new();
    let rows: Vec<Vec<Datum>> = (0..3_000).map(|i| vec![Datum::Int8(i)]).collect();
    src.insert(&l, &rows).unwrap();
    src.insert(&e, &[]).unwrap();
    let left = || {
        Box::new(PhysicalPlan::Project {
            input: Box::new(PhysicalPlan::SeqScan {
                table: l.clone(),
                projection: vec![0],
                filter: None,
            }),
            exprs: vec![(
                Expr::lit(Datum::Int8(1)).binary(
                    BinaryOp::Div,
                    Expr::col(0).binary(BinaryOp::Sub, Expr::lit(Datum::Int8(2_500))),
                ),
                "x".into(),
            )],
        })
    };
    let right = || {
        Box::new(PhysicalPlan::SeqScan {
            table: e.clone(),
            projection: vec![0],
            filter: None,
        })
    };
    let budget = MemoryBudget::new(1 << 20);
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let go = |p: &PhysicalPlan| {
        crate::ops::build(p, &budget).and_then(|mut op| collect(op.as_mut(), &cx))
    };
    for kind in [JoinKind::Inner, JoinKind::Semi] {
        let nested = PhysicalPlan::NestedLoopJoin {
            left: left(),
            right: right(),
            kind,
            predicate: Some(Expr::col(1).binary(BinaryOp::Gt, Expr::col(0))),
        };
        assert_eq!(
            go(&nested).unwrap_err().state,
            crate::error::SqlState::DivisionByZero
        );
        let hash = PhysicalPlan::HashJoin {
            left: left(),
            right: right(),
            kind,
            keys: vec![(Expr::col(0), Expr::col(0))],
            residual: None,
        };
        assert_eq!(go(&hash).unwrap(), Vec::<Vec<Datum>>::new());
    }
}

/// Under `LIMIT 1`, a left row that raises after the first is never
/// reached, as in Postgres 17 over `a(x, z) = {(1,1), (2,0), (3,1)}`,
/// `b(y) = {1, 2, 3}`: `EXISTS (.. b.y = a.x AND b.y / a.z > 0)`, `NOT
/// EXISTS (.. AND b.y / a.z > 5)` and `JOIN b ON b.y = a.x / a.z` each
/// return the first row; without the limit each raises `22012`.
#[test]
fn a_failing_left_row_waits_for_the_rows_before_it() {
    let mut a = table(vec![
        Field::new("x", SqlType::INT8, true),
        Field::new("z", SqlType::INT8, true),
    ]);
    a.id = 1;
    let mut b = table(vec![Field::new("y", SqlType::INT8, true)]);
    b.id = 2;
    let i = |v: i64| Datum::Int8(v);
    let mut src = MemSource::new();
    src.insert(&a, &[vec![i(1), i(1)], vec![i(2), i(0)], vec![i(3), i(1)]])
        .unwrap();
    src.insert(&b, &[vec![i(1)], vec![i(2)], vec![i(3)]])
        .unwrap();
    let scan_of = |t: &TableRef| {
        Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: (0..t.columns.len()).collect(),
            filter: None,
        })
    };
    let lit = |v| Expr::lit(Datum::Int8(v));
    let y_over_z = || Expr::col(2).binary(BinaryOp::Div, Expr::col(1));
    let cases = [
        (
            JoinKind::Semi,
            vec![(Expr::col(0), Expr::col(0))],
            Some(y_over_z().binary(BinaryOp::Gt, lit(0))),
            vec![i(1), i(1)],
        ),
        (
            JoinKind::Anti,
            vec![(Expr::col(0), Expr::col(0))],
            Some(y_over_z().binary(BinaryOp::Gt, lit(5))),
            vec![i(1), i(1)],
        ),
        (
            JoinKind::Inner,
            vec![(
                Expr::col(0).binary(BinaryOp::Div, Expr::col(1)),
                Expr::col(0),
            )],
            None,
            vec![i(1), i(1), i(1)],
        ),
    ];
    let budget = MemoryBudget::new(1 << 20);
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    for (kind, keys, residual, first) in cases {
        let join = PhysicalPlan::HashJoin {
            left: scan_of(&a),
            right: scan_of(&b),
            kind,
            keys,
            residual,
        };
        let limited = PhysicalPlan::Limit {
            input: Box::new(join.clone()),
            limit: Some(lit(1)),
            offset: None,
        };
        let go = |p: &PhysicalPlan| {
            crate::ops::build(p, &budget).and_then(|mut op| collect(op.as_mut(), &cx))
        };
        assert_eq!(go(&limited).unwrap(), vec![first], "{kind:?}");
        assert_eq!(
            go(&join).unwrap_err().state,
            crate::error::SqlState::DivisionByZero,
            "{kind:?}"
        );
    }
}

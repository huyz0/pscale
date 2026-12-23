//! Sort and top-N under heavy ties: few distinct values, floats with NaN,
//! `-0`, infinities and nulls, keys that are expressions, and limits small
//! enough that the top-N cut-off runs (AC-68).

use std::cmp::Ordering;

use super::ops::{key_cmp, run, show, table};
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Context, build, collect};
use crate::plan::{PhysicalPlan, SortKey};
use crate::scalar::eval::{Env, eval_row};
use crate::testgen::Rng;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

fn value(rng: &mut Rng, col: usize) -> Datum {
    if rng.chance(8) {
        return Datum::Null;
    }
    match col {
        0 => Datum::Int4(rng.below(7) as i32 - 3),
        1 => {
            const F: [f64; 7] = [
                f64::NAN,
                -0.0,
                0.0,
                f64::INFINITY,
                f64::NEG_INFINITY,
                1.5,
                -2.25,
            ];
            Datum::Float8(F[rng.below(F.len() as u64) as usize])
        }
        2 => Datum::Text(["", "a", "ab", "b"][rng.below(4) as usize].into()),
        _ => Datum::Int8(rng.below(5) as i64),
    }
}

#[test]
fn ties_nulls_and_cut_off_equal_a_stable_reference_sort() {
    // Stored the other way round and before others, so that a scan told of the cut-off reads the
    // rest of the rows it still wants on their own.
    let mut fields = vec![
        Field::new("id", SqlType::INT4, false),
        Field::new("l", SqlType::INT8, true),
        Field::new("s", SqlType::TEXT, true),
        Field::new("f", SqlType::FLOAT8, true),
        Field::new("i", SqlType::INT4, true),
    ];
    fields.extend((0..16).map(|_| Field::new("more", SqlType::INT4, false)));
    let t = table(fields);
    for seed in 0..40 {
        let mut rng = Rng::new(7_000 + seed);
        let n = if seed % 4 == 0 {
            9_000
        } else {
            3_000 + rng.below(3_000) as usize
        };
        let rows: Vec<Vec<Datum>> = (0..n)
            .map(|r| {
                let mut row: Vec<Datum> = (0..4).map(|c| value(&mut rng, c)).collect();
                row.push(Datum::Int4(r as i32));
                row
            })
            .collect();
        let mut src = MemSource::new();
        let stored = |row: &Vec<Datum>| {
            let more = (0..16).map(|_| row[4].clone());
            row.iter().rev().cloned().chain(more).collect()
        };
        src.insert(&t, &rows.iter().map(stored).collect::<Vec<_>>())
            .unwrap();
        // Keys: plain columns and `i * 2 + l`-style expressions.
        let keys: Vec<SortKey> = (0..1 + rng.below(3))
            .map(|_| {
                let expr = match rng.below(5) {
                    4 => Expr::col(0).binary(BinaryOp::Mul, Expr::lit(Datum::Int4(-1))),
                    c => Expr::col(c as usize),
                };
                SortKey {
                    expr,
                    descending: rng.chance(2),
                    nulls_first: rng.chance(2),
                }
            })
            .collect();
        let env = Env::default();
        let key_of = |row: &[Datum]| -> Vec<Datum> {
            keys.iter()
                .map(|k| eval_row(&k.expr, row, &env).unwrap())
                .collect()
        };
        let mut want: Vec<(Vec<Datum>, Vec<Datum>)> =
            rows.iter().map(|r| (key_of(r), r.clone())).collect();
        // Of every other table only some rows, and columns picked once more on the way.
        let some = seed % 2 == 1;
        if some {
            want.retain(|(_, r)| matches!(r[3], Datum::Int8(l) if l > 0));
        }
        let zero = Expr::lit(Datum::Int8(0));
        want.sort_by(|a, b| {
            for (k, (x, y)) in keys.iter().zip(a.0.iter().zip(&b.0)) {
                let o = key_cmp(x, y, k);
                if o != Ordering::Equal {
                    return o;
                }
            }
            Ordering::Equal
        });
        let want: Vec<Vec<Datum>> = want.into_iter().map(|p| p.1).collect();
        let scan = PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: (0..5).rev().collect(),
            filter: some.then(|| Expr::col(1).binary(BinaryOp::Gt, zero)),
        };
        let scan = match seed % 3 {
            0 => scan,
            _ => PhysicalPlan::Project {
                input: Box::new(scan),
                exprs: (0..5).map(|c| (Expr::col(c), "c".into())).collect(),
            },
        };
        let sort = PhysicalPlan::Sort {
            input: Box::new(scan),
            keys,
        };
        let got = run(&sort, &src, &MemoryBudget::new(1 << 30)).unwrap();
        assert_eq!(show(&got), show(&want), "seed {seed}");
        for lim in [0i64, 1, 7, 100, 999] {
            let off = rng.below(3) as i64;
            let top = PhysicalPlan::Limit {
                input: Box::new(sort.clone()),
                limit: Some(Expr::lit(Datum::Int8(lim))),
                offset: Some(Expr::lit(Datum::Int8(off))),
            };
            let got = run(&top, &src, &MemoryBudget::new(1 << 30)).unwrap();
            let w: Vec<Vec<Datum>> = want
                .iter()
                .skip(off as usize)
                .take(lim as usize)
                .cloned()
                .collect();
            assert_eq!(show(&got), show(&w), "top {lim} offset {off} seed {seed}");
        }
    }
}

/// A `LIMIT` over `ORDER BY` keeps only the first rows while
/// sorting (Postgres's bounded sort), so a top-N fits a budget the whole
/// sort does not, with an absent, null or constant `OFFSET`, or with counts that are parameters,
/// and where a projection is between the two.
#[test]
fn a_limit_bounds_the_sort_under_a_budget() {
    let t = table(vec![Field::new("x", SqlType::INT8, false)]);
    let n = 100_000i64;
    let rows: Vec<Vec<Datum>> = (0..n).map(|i| vec![Datum::Int8(i * 7919 % n)]).collect();
    let mut src = MemSource::new();
    src.insert(&t, &rows).unwrap();
    let sort = PhysicalPlan::Sort {
        input: Box::new(PhysicalPlan::SeqScan {
            table: t,
            projection: vec![0],
            filter: None,
        }),
        keys: vec![SortKey {
            expr: Expr::col(0),
            descending: true,
            nulls_first: true,
        }],
    };
    let small = || MemoryBudget::new(256 << 10);
    let whole = run(&sort, &src, &small()).unwrap_err();
    assert_eq!(whole.state, crate::error::SqlState::OutOfMemory);
    let lit = Expr::lit;
    let counts = [
        (lit(Datum::Int8(3)), None, 0),
        (lit(Datum::Int8(3)), Some(lit(Datum::Int8(2))), 2),
        (lit(Datum::Int8(3)), Some(Expr::null(SqlType::INT8)), 0),
        (lit(Datum::Int8(3)), Some(lit(Datum::Int8(1))), 1),
    ];
    for (limit, offset, skip) in counts {
        let top = PhysicalPlan::Limit {
            input: Box::new(sort.clone()),
            limit: Some(limit),
            offset,
        };
        let got = run(&top, &src, &small()).unwrap();
        let want: Vec<Vec<Datum>> = (0..3)
            .map(|i| vec![Datum::Int8(n - 1 - skip - i)])
            .collect();
        assert_eq!(got, want, "skip {skip}");
    }
    let param = |index| {
        Some(Expr::Param {
            index,
            ty: SqlType::INT8,
        })
    };
    let top = PhysicalPlan::Limit {
        input: Box::new(PhysicalPlan::Project {
            input: Box::new(sort),
            exprs: vec![(
                Expr::col(0).binary(BinaryOp::Add, lit(Datum::Int8(1))),
                "y".into(),
            )],
        }),
        limit: param(1),
        offset: param(2),
    };
    let params = [Datum::Int8(2), Datum::Int8(4)];
    let budget = small();
    let cx = Context {
        env: Env {
            params: &params,
            ..Env::default()
        },
        source: &src,
        interrupt: None,
    };
    let mut op = build(&top, &budget).unwrap();
    let got = collect(op.as_mut(), &cx).unwrap();
    assert_eq!(got, [[Datum::Int8(n - 4)], [Datum::Int8(n - 5)]]);
}

/// A later key that fails on a row far behind the first ones fails the query, though the first key
/// says that the row is not among them.
#[test]
fn a_later_key_fails_beyond_the_cut_off() {
    let t = table(vec![
        Field::new("a", SqlType::INT4, false),
        Field::new("b", SqlType::INT4, false),
    ]);
    let n = 9_000;
    let row = |i| vec![Datum::Int4(i), Datum::Int4(i32::from(i + 1 < n))];
    let mut src = MemSource::new();
    src.insert(&t, &(0..n).map(row).collect::<Vec<_>>())
        .unwrap();
    let fails = Expr::lit(Datum::Int4(10)).binary(BinaryOp::Div, Expr::col(1));
    let top = PhysicalPlan::Limit {
        input: Box::new(PhysicalPlan::Sort {
            input: Box::new(PhysicalPlan::SeqScan {
                table: t,
                projection: vec![0, 1],
                filter: None,
            }),
            keys: vec![SortKey::asc(Expr::col(0)), SortKey::asc(fails)],
        }),
        limit: Some(Expr::lit(Datum::Int8(1))),
        offset: None,
    };
    let e = run(&top, &src, &MemoryBudget::new(1 << 30)).unwrap_err();
    assert_eq!(e.state, crate::error::SqlState::DivisionByZero);
}

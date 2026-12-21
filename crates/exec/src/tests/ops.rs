//! Streaming operators and sort against a row-at-a-time model: scan,
//! filter, project and limit over random tables; sort against a stable
//! reference sort (AC-68); budgets (AC-69); unsupported plans (AC-76).

use std::cmp::Ordering;

use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Context, build, collect};
use crate::plan::{PhysicalPlan, SortKey, TableRef};
use crate::scalar::eval::{Env, eval_row};
use crate::testgen::source::MemSource;
use crate::testgen::{Rng, random_batch, random_expr};
use crate::types::{Datum, Field, SqlType, float8_cmp};

pub(super) fn table(schema: Vec<Field>) -> TableRef {
    TableRef {
        id: 7,
        name: "t".into(),
        columns: schema,
        primary_key: vec![],
    }
}

/// A random table of `n` rows in a source.
fn random_table(rng: &mut Rng, n: usize) -> (TableRef, Vec<Vec<Datum>>, MemSource) {
    let (schema, batch) = random_batch(rng, n);
    let rows: Vec<Vec<Datum>> = (0..n).map(|i| batch.row(i)).collect();
    let t = table(schema);
    let mut src = MemSource::new();
    src.insert(&t, &rows).unwrap();
    (t, rows, src)
}

pub(super) fn show(rows: &[Vec<Datum>]) -> Vec<String> {
    rows.iter().map(|r| format!("{r:?}")).collect()
}

pub(super) fn run(
    plan: &PhysicalPlan,
    src: &MemSource,
    budget: &MemoryBudget,
) -> crate::error::Result<Vec<Vec<Datum>>> {
    let cx = Context {
        env: Env::default(),
        source: src,
    };
    let mut op = build(plan, budget)?;
    collect(op.as_mut(), &cx)
}

#[test]
fn scan_filter_project_limit_equal_the_row_model() {
    for seed in 0..120 {
        let mut rng = Rng::new(seed);
        // Past one batch on some seeds.
        let n = if seed % 10 == 0 {
            2_500 + rng.below(3_000) as usize
        } else {
            rng.below(60) as usize
        };
        let (t, rows, src) = random_table(&mut rng, n);
        let schema = t.columns.clone();
        let pred = random_expr(&mut rng, &schema, SqlType::BOOL, 2);
        let projection: Vec<usize> = (0..schema.len())
            .filter(|_| rng.chance(2))
            .chain([2])
            .collect();
        let proj_schema: Vec<Field> = projection.iter().map(|&i| schema[i].clone()).collect();
        let e = random_expr(&mut rng, &proj_schema, SqlType::INT8, 2);
        let (lim, off) = (rng.below(40) as i64, rng.below(10) as i64);
        let scan = PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: projection.clone(),
            filter: Some(pred.clone()),
        };
        let plan = PhysicalPlan::Limit {
            input: Box::new(PhysicalPlan::Project {
                input: Box::new(scan),
                exprs: vec![(e.clone(), "e".into()), (Expr::col(0), "c".into())],
            }),
            limit: Some(Expr::lit(Datum::Int8(lim))),
            offset: Some(Expr::lit(Datum::Int8(off))),
        };
        // The model: row by row.
        let env = Env::default();
        let mut want = Ok(Vec::new());
        for r in &rows {
            let keep = match eval_row(&pred, r, &env) {
                Ok(Datum::Bool(true)) => true,
                Ok(_) => false,
                Err(x) => {
                    want = Err(x);
                    break;
                }
            };
            if keep {
                let pr: Vec<Datum> = projection.iter().map(|&i| r[i].clone()).collect();
                match eval_row(&e, &pr, &env) {
                    Ok(v) => {
                        if let Ok(w) = &mut want {
                            w.push(vec![v, pr[0].clone()]);
                        }
                    }
                    Err(x) => {
                        want = Err(x);
                        break;
                    }
                }
            }
        }
        let got = run(&plan, &src, &MemoryBudget::new(1 << 30));
        match (got, want) {
            (Ok(g), Ok(w)) => {
                let w: Vec<Vec<Datum>> = w
                    .into_iter()
                    .skip(off as usize)
                    .take(lim as usize)
                    .collect();
                assert_eq!(show(&g), show(&w), "seed {seed}");
            }
            // Errors may come from a different row once vectorized, but
            // both must fail.
            (Err(_), Err(_)) => {}
            (g, w) => panic!("seed {seed}: {g:?} vs {w:?}"),
        }
    }
}

/// Postgres's order for one key, on values.
pub(super) fn key_cmp(a: &Datum, b: &Datum, k: &SortKey) -> Ordering {
    match (a.is_null(), b.is_null()) {
        (true, true) => Ordering::Equal,
        (true, false) => {
            if k.nulls_first {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (false, true) => {
            if k.nulls_first {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        _ => {
            let o = match (a, b) {
                (Datum::Float8(x), Datum::Float8(y)) => float8_cmp(*x, *y),
                _ => crate::scalar::ops::cmp(a, b),
            };
            if k.descending { o.reverse() } else { o }
        }
    }
}

#[test]
fn sort_and_top_n_equal_a_stable_reference_sort() {
    for seed in 0..80 {
        let mut rng = Rng::new(1000 + seed);
        let n = if seed % 8 == 0 {
            3_000 + rng.below(4_000) as usize
        } else {
            rng.below(80) as usize
        };
        let (t, rows, src) = random_table(&mut rng, n);
        let cols: Vec<usize> = (0..1 + rng.below(3))
            .map(|_| rng.below(t.columns.len() as u64) as usize)
            .collect();
        let keys: Vec<SortKey> = cols
            .iter()
            .map(|&c| SortKey {
                expr: Expr::col(c),
                descending: rng.chance(2),
                nulls_first: rng.chance(2),
            })
            .collect();
        let scan = PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: (0..t.columns.len()).collect(),
            filter: None,
        };
        let sort = PhysicalPlan::Sort {
            input: Box::new(scan),
            keys: keys.clone(),
        };
        let mut want = rows.clone();
        want.sort_by(|a, b| {
            for (k, &c) in keys.iter().zip(&cols) {
                let o = key_cmp(&a[c], &b[c], k);
                if o != Ordering::Equal {
                    return o;
                }
            }
            Ordering::Equal
        });
        let got = run(&sort, &src, &MemoryBudget::new(1 << 30)).unwrap();
        assert_eq!(show(&got), show(&want), "seed {seed}");
        let lim = rng.below(n as u64 + 5) as i64;
        let off = rng.below(5) as i64;
        let top = PhysicalPlan::Limit {
            input: Box::new(sort),
            limit: Some(Expr::lit(Datum::Int8(lim))),
            offset: Some(Expr::lit(Datum::Int8(off))),
        };
        let got = run(&top, &src, &MemoryBudget::new(1 << 30)).unwrap();
        let w: Vec<Vec<Datum>> = want
            .into_iter()
            .skip(off as usize)
            .take(lim as usize)
            .collect();
        assert_eq!(show(&got), show(&w), "top-N seed {seed}");
    }
}

#[test]
fn a_sort_past_its_budget_fails_with_53200_and_gives_it_back() {
    let mut rng = Rng::new(5);
    let (t, _, src) = random_table(&mut rng, 5_000);
    let scan = PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: vec![2, 7],
        filter: None,
    };
    let sort = PhysicalPlan::Sort {
        input: Box::new(scan),
        keys: vec![SortKey::asc(Expr::col(0))],
    };
    let budget = MemoryBudget::new(16 * 1024);
    let e = run(&sort, &src, &budget).unwrap_err();
    assert_eq!(e.state, SqlState::OutOfMemory);
    assert_eq!(budget.used(), 0);
    let roomy = MemoryBudget::new(64 << 20);
    assert_eq!(run(&sort, &src, &roomy).unwrap().len(), 5_000);
    assert_eq!(roomy.used(), 0);
}

#[test]
fn limits_and_values() {
    let mut src = MemSource::new();
    let t = table(vec![Field::new("a", SqlType::INT4, false)]);
    src.insert(&t, &[vec![Datum::Int4(1)], vec![Datum::Int4(2)]])
        .unwrap();
    let scan = || {
        Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: vec![0],
            filter: None,
        })
    };
    let as_expr = |d: Datum| {
        if d == Datum::Null {
            Expr::null(SqlType::INT8)
        } else {
            Expr::lit(d)
        }
    };
    let lim = |l: Datum, o: Datum| PhysicalPlan::Limit {
        input: scan(),
        limit: Some(as_expr(l)),
        offset: Some(as_expr(o)),
    };
    let b = MemoryBudget::new(1 << 20);
    assert_eq!(
        run(&lim(Datum::Int8(-1), Datum::Int8(0)), &src, &b)
            .unwrap_err()
            .state,
        SqlState::InvalidRowCountInLimitClause
    );
    assert_eq!(
        run(&lim(Datum::Int8(1), Datum::Int8(-1)), &src, &b)
            .unwrap_err()
            .state,
        SqlState::InvalidRowCountInResultOffsetClause
    );
    assert_eq!(
        run(&lim(Datum::Null, Datum::Null), &src, &b).unwrap().len(),
        2
    );
    assert_eq!(
        run(&lim(Datum::Int8(0), Datum::Int8(0)), &src, &b)
            .unwrap()
            .len(),
        0
    );
    // A non-constant LIMIT is evaluated once, before the first row.
    let p = PhysicalPlan::Limit {
        input: scan(),
        limit: Some(Expr::lit(Datum::Int8(1)).binary(BinaryOp::Add, Expr::lit(Datum::Int8(0)))),
        offset: None,
    };
    assert_eq!(run(&p, &src, &b).unwrap(), vec![vec![Datum::Int4(1)]]);
    let values = PhysicalPlan::Values {
        schema: vec![Field::new("v", SqlType::INT4, true)],
        rows: vec![
            vec![Expr::lit(Datum::Int4(3))],
            vec![Expr::null(SqlType::INT4)],
        ],
    };
    assert_eq!(
        run(&values, &src, &b).unwrap(),
        vec![vec![Datum::Int4(3)], vec![Datum::Null]]
    );
    let filtered = PhysicalPlan::Filter {
        input: scan(),
        predicate: Expr::col(0).binary(BinaryOp::Gt, Expr::lit(Datum::Int4(1))),
    };
    assert_eq!(
        run(&filtered, &src, &b).unwrap(),
        vec![vec![Datum::Int4(2)]]
    );
    let missing = PhysicalPlan::SeqScan {
        table: TableRef {
            id: 99,
            ..t.clone()
        },
        projection: vec![0],
        filter: None,
    };
    assert_eq!(
        run(&missing, &src, &b).unwrap_err().state,
        SqlState::UndefinedTable
    );
}

/// A plan the executor cannot run yet fails at build, before any row.
#[test]
fn unsupported_plans_fail_with_0a000_at_build() {
    let t = table(vec![
        Field::new("a", SqlType::INT4, false),
        Field::new("f", SqlType::of(crate::types::TypeKind::Float4), true),
    ]);
    let b = MemoryBudget::new(1 << 20);
    let scan = PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: vec![0],
        filter: None,
    };
    assert_eq!(
        build(&scan, &b).err().map(|e| e.state),
        Some(SqlState::FeatureNotSupported)
    );
    let t2 = table(vec![Field::new("a", SqlType::INT4, false)]);
    let ok = PhysicalPlan::SeqScan {
        table: t2.clone(),
        projection: vec![0],
        filter: None,
    };
    let del = PhysicalPlan::Delete {
        table: t2.clone(),
        source: Box::new(ok.clone()),
        returning: vec![],
    };
    assert_eq!(
        build(&del, &b).err().map(|e| e.state),
        Some(SqlState::FeatureNotSupported)
    );
    let cast = PhysicalPlan::Project {
        input: Box::new(ok),
        exprs: vec![(
            Expr::Cast {
                arg: Box::new(Expr::col(0)),
                to: SqlType::of(crate::types::TypeKind::Float4),
            },
            "x".into(),
        )],
    };
    assert_eq!(
        build(&cast, &b).err().map(|e| e.state),
        Some(SqlState::FeatureNotSupported)
    );
}

//! Random plans over two random tables, `t` and `u`.

use pscale_exec::expr::{AggExpr, AggFunc, Expr};
use pscale_exec::plan::{JoinKind, PhysicalPlan, SortKey, TableRef};
use pscale_exec::testgen::{Rng, random_aggs, random_batch, random_expr};
use pscale_exec::types::{Datum, Field, Schema, SqlType, TypeKind};

/// A table of `n` random rows with a unique `id` first.
pub fn table(rng: &mut Rng, id: u64, name: &str, n: usize) -> (TableRef, Vec<Vec<Datum>>) {
    let (schema, batch) = random_batch(rng, n);
    let mut columns = vec![Field::new("id", SqlType::INT4, false)];
    columns.extend(schema);
    let rows = (0..n)
        .map(|i| {
            let mut r = vec![Datum::Int4(i as i32)];
            r.extend(batch.row(i));
            r
        })
        .collect();
    let t = TableRef {
        alias: None,
        id,
        name: name.into(),
        columns,
        primary_key: vec![],
        short: None,
        scan: 0,
        heap: 0,
    };
    (t, rows)
}

/// Float and numeric values that compare equal but print differently
/// (`-0` and `0`, `1.0` and `1.00`, `1 mon` and `30 days`), and float sums, depend on the order
/// rows arrive in; Postgres may choose another order (a sort for
/// `DISTINCT`, another join order). Where it can, such columns stay out.
fn exact(ty: SqlType) -> bool {
    !matches!(
        ty.kind,
        TypeKind::Float4 | TypeKind::Float8 | TypeKind::Numeric | TypeKind::Interval
    )
}

const TYPES: [SqlType; 7] = [
    SqlType::BOOL,
    SqlType::INT4,
    SqlType::INT8,
    SqlType::FLOAT8,
    SqlType::NUMERIC,
    SqlType::TEXT,
    SqlType::DATE,
];

fn scan(t: &TableRef, rng: &mut Rng) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: (0..t.columns.len()).collect(),
        filter: rng
            .chance(2)
            .then(|| random_expr(rng, &t.columns, SqlType::BOOL, 2)),
    }
}

/// One random plan, and whether its order is fixed.
pub fn random_plan(rng: &mut Rng, t: &TableRef, u: &TableRef) -> (PhysicalPlan, bool) {
    let mut p = scan(t, rng);
    let mut ids = vec![0usize];
    let mut reordered = false;
    if rng.chance(2) {
        let right = scan(u, rng);
        let kind = rng.pick(&[
            JoinKind::Inner,
            JoinKind::Left,
            JoinKind::Semi,
            JoinKind::Anti,
        ]);
        let w = t.columns.len();
        let both: Schema = t.columns.iter().chain(&u.columns).cloned().collect();
        let residual = rng
            .chance(3)
            .then(|| random_expr(rng, &both, SqlType::BOOL, 1));
        p = if rng.chance(4) {
            PhysicalPlan::NestedLoopJoin {
                left: Box::new(p),
                right: Box::new(right),
                kind,
                predicate: residual,
            }
        } else {
            // A key column of one type on both sides, skipping `id`.
            let c = 1 + rng.below(w as u64 - 1) as usize;
            PhysicalPlan::HashJoin {
                left: Box::new(p),
                right: Box::new(right),
                kind,
                keys: vec![(Expr::col(c), Expr::col(c))],
                residual,
            }
        };
        if matches!(kind, JoinKind::Inner | JoinKind::Left) {
            ids.push(w);
        }
        reordered = true;
    }
    let schema = p.schema().expect("types");
    if rng.chance(3) {
        p = PhysicalPlan::Filter {
            input: Box::new(p),
            predicate: random_expr(rng, &schema, SqlType::BOOL, 2),
        };
    }
    if rng.chance(3) {
        // Grouped: the ids are gone, so no limit after it.
        let mut keys: Vec<Expr> = (0..rng.below(3))
            .map(|_| Expr::col(1 + rng.below(schema.len() as u64 - 1) as usize))
            .collect();
        let mut aggs = random_aggs(rng, &schema);
        if reordered || aggs.iter().any(|a| a.distinct) {
            let keep = |e: &Expr| e.ty(&schema).is_ok_and(exact);
            keys.retain(|k: &Expr| keep(k));
            aggs.retain(|a: &AggExpr| a.arg.as_ref().is_none_or(keep));
        }
        if aggs.is_empty() && keys.is_empty() {
            aggs.push(AggExpr::new(AggFunc::CountStar, None));
        }
        let p = PhysicalPlan::HashAggregate {
            input: Box::new(p),
            group_by: keys.into_iter().map(|k| (k, "g".into())).collect(),
            aggs: aggs.into_iter().map(|a| (a, "a".into())).collect(),
        };
        return (p, false);
    }
    if rng.chance(3) {
        let n = 1 + rng.below(3);
        let mut exprs: Vec<(Expr, String)> =
            ids.iter().map(|&i| (Expr::col(i), "id".into())).collect();
        for _ in 0..n {
            let ty = rng.pick(&TYPES);
            exprs.push((random_expr(rng, &schema, ty, 2), "x".into()));
        }
        ids = (0..ids.len()).collect();
        p = PhysicalPlan::Project {
            input: Box::new(p),
            exprs,
        };
    }
    if rng.chance(2) {
        // Ordered by some columns, then the ids: a total order.
        let s = p.schema().expect("types");
        let mut keys: Vec<SortKey> = (0..rng.below(3))
            .map(|_| SortKey {
                expr: Expr::col(rng.below(s.len() as u64) as usize),
                descending: rng.chance(2),
                nulls_first: rng.chance(2),
            })
            .collect();
        keys.extend(ids.iter().map(|&i| SortKey::asc(Expr::col(i))));
        // The first of each stretch equal in some of the first keys.
        let on: Vec<usize> = (keys[..rng.below(keys.len() as u64) as usize + 1].iter())
            .filter_map(|k| match k.expr {
                Expr::Column(i) => Some(i),
                _ => None,
            })
            .collect();
        p = PhysicalPlan::Sort {
            input: Box::new(p),
            keys,
        };
        if rng.chance(4) {
            p = PhysicalPlan::First {
                input: Box::new(p),
                on,
            };
        }
        if rng.chance(2) {
            p = PhysicalPlan::Limit {
                input: Box::new(p),
                // `LIMIT` three times in four, else only `OFFSET`.
                limit: (!rng.chance(4)).then(|| Expr::lit(Datum::Int8(rng.below(8) as i64))),
                offset: rng
                    .chance(2)
                    .then(|| Expr::lit(Datum::Int8(rng.below(5) as i64))),
            };
        }
        return (p, true);
    }
    (p, false)
}

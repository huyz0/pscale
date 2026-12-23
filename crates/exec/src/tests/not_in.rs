//! `NOT IN` as a hash join against what Postgres says it is: a row is kept if its key is not equal
//! to any of the other side's, and none of those comparisons is null.

use super::ops::table;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::Context;
use crate::ops::collect;
use crate::plan::{JoinKind, PhysicalPlan, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::Rng;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

fn scan(t: &TableRef) -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: vec![0],
        filter: None,
    })
}

/// The rows of `l NOT IN r`, the left key being `key` of its column.
fn not_in(l: &[Datum], r: &[Datum], key: Expr) -> crate::error::Result<Vec<Datum>> {
    let int = || vec![Field::new("k", SqlType::INT8, true)];
    let (mut lt, mut rt) = (table(int()), table(int()));
    (lt.id, rt.id) = (1, 2);
    let mut src = MemSource::new();
    let rows = |v: &[Datum]| v.iter().map(|d| vec![d.clone()]).collect::<Vec<_>>();
    src.insert(&lt, &rows(l)).unwrap();
    src.insert(&rt, &rows(r)).unwrap();
    let plan = PhysicalPlan::HashJoin {
        left: scan(&lt),
        right: scan(&rt),
        kind: JoinKind::NotIn,
        keys: vec![(key, Expr::col(0))],
        residual: None,
    };
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let mut op = crate::ops::build(&plan, &MemoryBudget::new(1 << 26)).unwrap();
    let rows = collect(op.as_mut(), &cx)?;
    Ok(rows.into_iter().flatten().collect())
}

#[test]
fn a_null_on_either_side_may_be_equal() {
    for seed in 0..200 {
        let mut rng = Rng::new(seed);
        let mut side = |most: u64, nulls: bool| -> Vec<Datum> {
            let n = rng.below(most);
            (0..n)
                .map(|_| match nulls && rng.chance(20) {
                    true => Datum::Null,
                    false => Datum::Int8(rng.below(60) as i64),
                })
                .collect()
        };
        // Batches of the left in which nothing is kept, and more than one.
        let l = side(if seed % 10 == 0 { 3000 } else { 50 }, true);
        let r = side(if seed % 5 == 0 { 1 } else { 30 }, seed % 2 == 0);
        let want: Vec<Datum> = l
            .iter()
            .filter(|x| r.iter().all(|y| !x.is_null() && !y.is_null() && *x != y))
            .cloned()
            .collect();
        assert_eq!(not_in(&l, &r, Expr::col(0)).unwrap(), want, "seed {seed}");
    }
}

/// With nothing to compare it with, the key is not computed, as Postgres's hashed subplan does not;
/// beside one row it is, and raises.
#[test]
fn a_key_is_computed_only_to_be_compared() {
    let zero = [Datum::Int8(0)];
    let fails = || Expr::lit(Datum::Int8(1)).binary(BinaryOp::Div, Expr::col(0));
    assert_eq!(not_in(&zero, &[], fails()).unwrap(), zero);
    assert!(not_in(&zero, &[Datum::Null], fails()).is_err());
    assert!(not_in(&zero, &zero, fails()).is_err());
}

#[test]
fn a_join_of_more_than_one_key_is_no_not_in() {
    let t = table(vec![Field::new("k", SqlType::INT8, true)]);
    let key = || (Expr::col(0), Expr::col(0));
    let join = |keys, residual| PhysicalPlan::HashJoin {
        left: scan(&t),
        right: scan(&t),
        kind: JoinKind::NotIn,
        keys,
        residual,
    };
    assert!(join(vec![key()], None).schema().is_ok());
    assert!(join(vec![key(), key()], None).schema().is_err());
    assert!(join(vec![], None).schema().is_err());
    let one = Expr::lit(Datum::Bool(true));
    assert!(join(vec![key()], Some(one)).schema().is_err());
    let nested = PhysicalPlan::NestedLoopJoin {
        left: scan(&t),
        right: scan(&t),
        kind: JoinKind::NotIn,
        predicate: None,
    };
    assert!(nested.schema().is_err());
}

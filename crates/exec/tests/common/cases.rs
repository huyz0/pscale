//! Random plans that helpers may take part in, and how their answers compare with one thread's.

use std::collections::BTreeSet;
use std::sync::Arc;

use pscale_exec::plan::{JoinKind, PhysicalPlan};
use pscale_exec::testgen::Rng;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::Datum;

use super::crew::Answer;
use super::plans::prepare;
use super::random_plans::{random_plan, table};

fn aggregates(p: &PhysicalPlan) -> bool {
    matches!(p, PhysicalPlan::HashAggregate { .. }) || p.children().into_iter().any(aggregates)
}

/// A left join gives the rows without a match after the others of their
/// batch, and parts have other batches.
fn left_join(p: &PhysicalPlan) -> bool {
    use PhysicalPlan as P;
    matches!(
        p,
        P::HashJoin {
            kind: JoinKind::Left,
            ..
        } | P::NestedLoopJoin {
            kind: JoinKind::Left,
            ..
        }
    ) || p.children().into_iter().any(left_join)
}

/// `t` with many batches of a few random rows, `u` small, and plans.
pub fn case(seed: u64) -> (Arc<MemSource>, Vec<PhysicalPlan>) {
    let mut rng = Rng::new(seed);
    let n = 1 + rng.below(60) as usize;
    let (t, few) = table(&mut rng, 1, "t", n);
    let n = rng.below(20) as usize;
    let (u, small) = table(&mut rng, 2, "u", n);
    let rows = (0..4_000 + rng.below(12_000) as usize).map(|i| {
        let mut r = rng.pick(&few);
        r[0] = Datum::Int4(i as i32);
        r
    });
    let rows: Vec<_> = rows.collect();
    let part = 1 + rng.below(3_000) as usize;
    let mut src = MemSource::new().with_parts(part);
    src.insert(&t, &rows).unwrap();
    src.insert(&u, &small).unwrap();
    let plans = (0..4).map(|_| random_plan(&mut rng, &t, &u).0);
    let plans = plans.filter_map(|p| prepare(&p).ok()).collect();
    (Arc::new(src), plans)
}

pub fn compare(name: &str, plan: &PhysicalPlan, alone: &Answer, helped: &Answer) {
    // An aggregate computes its arguments a batch at a time, and parts have
    // other batches: which of two errors comes first may differ.
    let both = alone.1.is_some() && helped.1.is_some();
    if both && aggregates(plan) {
        return;
    }
    // The order of a sum may decide whether it passes 38 digits.
    let overflow = |a: &Answer| {
        let e = a.1.as_ref();
        e.is_some_and(|(_, m)| m == "value overflows numeric format")
    };
    if aggregates(plan) && (overflow(alone) || overflow(helped)) {
        return;
    }
    assert_eq!(alone.1, helped.1, "{name}: {plan:?}");
    if left_join(plan) {
        // Which row of a group is first, and in which order floats are
        // added, follow from the order of the rows.
        assert_eq!(alone.0.len(), helped.0.len(), "{name}: {plan:?}");
        let sorted = |a: &Answer| a.0.iter().cloned().collect::<BTreeSet<_>>();
        assert!(
            aggregates(plan) || sorted(alone) == sorted(helped),
            "{name}: {plan:?}"
        );
        return;
    }
    let differs = alone.0.iter().zip(&helped.0).position(|(a, b)| a != b);
    let at = differs.unwrap_or(alone.0.len().min(helped.0.len()));
    assert!(
        alone.0 == helped.0,
        "{name}: {} rows and {}, row {at} is {:?} and {:?} of {plan:?}",
        alone.0.len(),
        helped.0.len(),
        alone.0.get(at),
        helped.0.get(at),
    );
}

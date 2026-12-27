//! The code of plans for other nodes (OQ-108): random plans come back as they were, and a code that was
//! damaged on its way is refused or is another plan, which can be run or not, but panics nowhere.

mod common;

use std::collections::BTreeSet;

use common::plans;
use common::random_plans::{random_plan, table};
use pscale_exec::plan::PhysicalPlan;
use pscale_exec::plan::code::{Unknown, decode, encode};
use pscale_exec::testgen::Rng;
use pscale_exec::testgen::source::MemSource;

fn code(plan: &PhysicalPlan) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    encode(plan, &Unknown, &mut out).then_some(out)
}

fn kinds(plan: &PhysicalPlan, into: &mut BTreeSet<String>) {
    let name = format!("{plan:?}");
    into.insert(name.split([' ', '{']).next().unwrap().to_owned());
    plan.children().into_iter().for_each(|p| kinds(p, into));
}

#[test]
fn random_plans_answer_the_same_after_the_way_there() {
    let (mut sent, mut stayed, mut seen) = (0, 0, BTreeSet::new());
    for seed in 0..400 {
        let mut rng = Rng::new(seed);
        let (t, u) = (table(&mut rng, 1, "t", 20), table(&mut rng, 2, "u", 12));
        let mut src = MemSource::new();
        src.insert(&t.0, &t.1).unwrap();
        src.insert(&u.0, &u.1).unwrap();
        for _ in 0..4 {
            let (plan, ordered) = random_plan(&mut rng, &t.0, &u.0);
            let Some(bytes) = code(&plan) else {
                stayed += 1;
                continue;
            };
            sent += 1;
            kinds(&plan, &mut seen);
            let mut left = &bytes[..];
            let there = decode(&mut left).expect("a plan");
            assert!(left.is_empty(), "seed {seed}");
            assert_eq!(code(&there).as_ref(), Some(&bytes), "seed {seed}");
            let (want, got) = (
                plans::ours(&plan, ordered, &src),
                plans::ours(&there, ordered, &src),
            );
            assert_eq!(got, want, "seed {seed}");
        }
    }
    assert!(sent > 500, "{sent} of {} have a code", sent + stayed);
    assert!(stayed > 0);
    for kind in [
        "SeqScan",
        "Filter",
        "Project",
        "HashAggregate",
        "Sort",
        "Limit",
        "HashJoin",
    ] {
        assert!(seen.contains(kind), "no {kind} in {seen:?}");
    }
}

#[test]
fn a_damaged_code_is_no_plan_or_another() {
    let (mut refused, mut other) = (0, 0);
    for seed in 0..300 {
        let mut rng = Rng::new(seed);
        let (t, u) = (table(&mut rng, 1, "t", 3), table(&mut rng, 2, "u", 3));
        let mut src = MemSource::new();
        src.insert(&t.0, &t.1).unwrap();
        src.insert(&u.0, &u.1).unwrap();
        let Some(bytes) = code(&random_plan(&mut rng, &t.0, &u.0).0) else {
            continue;
        };
        for cut in 0..bytes.len() {
            assert!(
                decode(&mut &bytes[..cut]).is_none(),
                "seed {seed} cut at {cut}"
            );
        }
        for _ in 0..200 {
            let mut bad = bytes.clone();
            let at = rng.below(bad.len() as u64) as usize;
            bad[at] ^= 1 + rng.below(255) as u8;
            match decode(&mut &bad[..]) {
                Some(plan) => {
                    other += 1;
                    // It answers, or fails in order. All of them take minutes.
                    if other % 20 == 0 {
                        plans::ours(&plan, true, &src);
                    }
                }
                None => refused += 1,
            }
        }
    }
    assert!(
        refused > 1000 && other > 1000,
        "{refused} refused, {other} not"
    );
}

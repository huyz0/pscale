//! Conditions over nested queries.

use super::PlanSettings;
use super::tests::{on_a_deep_stack, root};

/// A condition is not moved to where it would be longer than a statement can be, or as deep as many.
#[test]
fn conditions_that_would_get_too_long_stay() {
    // Doubled 40 times, and 40 times 700 additions deep.
    for x in ["a + a".to_string(), format!("a{}", " + 1".repeat(700))] {
        // Enough for a debug build and 8,000 levels, and not for 28,000.
        on_a_deep_stack(move || {
            let nested = (0..40).fold("t".to_string(), |from, _| {
                format!("(select {x} as a, b from {from}) s")
            });
            let sql = format!("select b from {nested} where a > 5 order by a");
            let plan = root(&sql, PlanSettings::default()).expect("plans");
            let text = format!("{plan:?}");
            assert_eq!(text.matches("Gt").count(), 1, "{}", &text[..3000]);
            assert!(text.len() < 10_000_000, "{}", text.len());
        });
    }
}

/// Nor do all of a statement together get longer than so much.
#[test]
fn many_conditions_get_no_longer_than_one_statement_may() {
    let nested = (0..11).fold("t".to_string(), |from, _| {
        format!("(select a + a as a, b from {from}) s")
    });
    let all: Vec<String> = (0..1_000).map(|i| format!("a < {i}")).collect();
    let sql = format!("select b from {nested} where {}", all.join(" and "));
    on_a_deep_stack(move || {
        let plan = root(&sql, PlanSettings::default()).expect("plans");
        let sums = format!("{plan:?}").matches("Add").count();
        // The first of them go all the way down.
        assert!((50_000..140_000).contains(&sums), "{sums}");
    });
}

/// What is long by its own text costs nothing to move.
#[test]
fn a_long_list_moves() {
    let list: Vec<String> = (0..9_000).map(|i| i.to_string()).collect();
    let sql = format!(
        "select x from (select b + 1 as x, a from t order by c) s where x in ({})",
        list.join(", ")
    );
    on_a_deep_stack(move || {
        let text = format!("{:?}", root(&sql, PlanSettings::default()).expect("plans"));
        let filter = text.find("filter: Some(Array").expect("in the scan");
        assert!(text.find("Sort").is_some_and(|sort| sort < filter));
    });
}

//! What a plan does not compute, read or sort for window functions, and which conditions go below.

use pscale_exec::plan::PhysicalPlan as P;

use super::PlanSettings;
use super::tests::root;

/// The nodes of `sql`'s plan from the top, those with one input: a window with how many functions
/// it computes, a scan with what it reads and whether it filters.
fn nodes(sql: &str) -> Vec<String> {
    let plan = root(sql, PlanSettings::default()).expect("plans");
    let (mut p, mut out) = (&plan, Vec::new());
    loop {
        out.push(match p {
            P::Project { .. } => "project".into(),
            P::Filter { .. } => "filter".into(),
            P::Limit { .. } => "limit".into(),
            P::HashAggregate { .. } => "aggregate".into(),
            P::Sort { keys, .. } => format!("sort {}", keys.len()),
            P::Window { calls, .. } => format!("window {}", calls.len()),
            P::SeqScan {
                projection, filter, ..
            } => {
                let filter = if filter.is_some() { " where" } else { "" };
                format!("scan {projection:?}{filter}")
            }
            P::IndexScan { index, .. } => format!("by {}", index.name),
            other => format!("{other:?}").chars().take(20).collect(),
        });
        match p.children().first() {
            Some(c) => p = c,
            None => return out,
        }
    }
}

#[track_caller]
fn is(sql: &str, want: &[&str]) {
    assert_eq!(nodes(sql), want, "{sql}");
}

#[test]
fn windows_of_one_order_share_a_sort() {
    let both =
        "select rank() over (partition by y order by x), sum(x) over (partition by y) from u";
    is(
        both,
        &["project", "window 1", "window 1", "sort 2", "scan [0, 1]"],
    );
    // What a function that reads no frame says of it makes no window of its own.
    let framed =
        "select row_number() over (order by x rows 2 preceding), rank() over (order by x) from u";
    is(framed, &["project", "window 2", "sort 1", "scan [0]"]);
    let others = "select rank() over (order by x), rank() over (order by y) from u";
    let two = [
        "project",
        "window 1",
        "sort 1",
        "window 1",
        "sort 1",
        "scan [0, 1]",
    ];
    is(others, &two);
}

#[test]
fn a_function_that_nothing_reads_is_not_computed() {
    let inner = "select x, rank() over (order by y) r, row_number() over (order by x) n from u";
    is(
        &format!("select x from ({inner}) s"),
        &["project", "scan [0]"],
    );
    let one = ["project", "window 1", "sort 1", "scan [0]"];
    is(&format!("select n from ({inner}) s"), &one);
}

/// The window that nothing reads had the sort of the one that is read.
#[test]
fn a_sort_stays_for_the_window_that_shared_it() {
    let inner = "select rank() over (partition by y order by x) r, sum(x) over (partition by y) s, \
                 count(*) over () c from u";
    let of = |read: &str| nodes(&format!("select {read} from ({inner}) q"));
    let whole = ["project", "window 1", "sort 1", "scan [0, 1]"];
    assert_eq!(of("s"), whole);
    let ordered = ["project", "window 1", "sort 2", "scan [0, 1]"];
    assert_eq!(of("r"), ordered);
    assert_eq!(of("c"), ["project", "window 1", "scan [0]"]);
    let both = ["project", "window 1", "window 1", "sort 2", "scan [0, 1]"];
    assert_eq!(of("r, s"), both);
}

#[test]
fn a_condition_goes_below_only_where_it_takes_whole_partitions() {
    let inner = "select x, y, rank() over (partition by y order by x) r from u";
    let of = |cond: &str| nodes(&format!("select r from ({inner}) s where {cond}"));
    let below = ["project", "window 1", "sort 2", "scan [0, 1] where"];
    assert_eq!(of("y = 'a'"), below);
    let above = ["project", "filter", "window 1", "sort 2", "scan [0, 1]"];
    assert_eq!(of("x = 1"), above);
    assert_eq!(of("r = 1"), above);
    // One window parts the rows by more than the other.
    let two =
        "select x, y, rank() over (partition by y, x) a, rank() over (partition by x) b from u";
    let sql = |cond: &str| nodes(&format!("select a, b from ({two}) s where {cond}"));
    assert!(sql("x = 1").last().unwrap().ends_with("where"));
    assert!(!sql("y = 'a'").last().unwrap().ends_with("where"));
}

#[test]
fn a_window_reads_rows_in_an_index_s_order() {
    let ranked = "select a, row_number() over (order by a) from t";
    is(ranked, &["project", "window 1", "scan [0]"]);
    // And so does what sorts by it above.
    let sorted = "select a, row_number() over (order by a) n from t order by a";
    is(sorted, &["project", "project", "window 1", "scan [0]"]);
}

#[test]
fn rows_that_a_window_sorted_are_not_sorted_again() {
    let few = "select x, rank() over (order by x) n from u order by x limit 3";
    is(
        few,
        &[
            "project", "limit", "project", "window 1", "sort 1", "scan [0]",
        ],
    );
    let part =
        "select y, x, rank() over (partition by y order by x desc) from u order by y, x desc";
    is(
        part,
        &["project", "project", "window 1", "sort 2", "scan [0, 1]"],
    );
    // In another order, by more than it sorted by, or by its result, they are.
    for by in ["x", "y, x", "y, x desc, n", "n", "y desc", "x + 1"] {
        let all = "select x, y, rank() over (partition by y order by x desc) n from u";
        let sql = format!("select x, y, n from ({all}) s order by {by}");
        let sorts = nodes(&sql).iter().filter(|n| n.starts_with("sort")).count();
        assert_eq!(sorts, 2, "{sql}");
    }
}

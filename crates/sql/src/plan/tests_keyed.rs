//! The tables that a join may read by key, and by which index.

use pscale_exec::plan::PhysicalPlan as P;

use super::PlanSettings;
use super::tests::body;

/// Each index a join in `sql`'s plan may read a table by, with a `*` if that finds one row a key.
fn marked(sql: &str, settings: PlanSettings) -> Vec<String> {
    fn go(p: &P, into: &mut Vec<String>) {
        if let P::Keyed { index, one, .. } = p {
            into.push(index.name.clone() + if *one { "*" } else { "" });
        }
        p.children().into_iter().for_each(|c| go(c, into));
    }
    let mut all = Vec::new();
    go(&body(sql, settings), &mut all);
    all.sort();
    all
}

#[test]
fn a_join_marks_the_tables_with_an_index_on_its_columns() {
    let t = "t_pkey*";
    for (sql, want) in [
        ("select u.y from u join t on t.a = u.x", vec![t]),
        ("select u.y from u join t on t.b = u.x", vec!["t_b"]),
        // Of a unique index one column alone.
        ("select u.y from u join k on k.p = u.x", vec!["k_pkey"]),
        // No index begins with the column.
        ("select u.y from u join t on t.c = u.y", vec![]),
        // Rows without a match are wanted of the left side.
        ("select u.y from t left join u on t.a = u.x", vec![]),
        ("select u.y from u left join t on t.a = u.x", vec![t]),
        (
            "select u.y from u where exists (select 1 from t where t.a = u.x)",
            vec![t],
        ),
        (
            "select u.y from u where not exists (select 1 from t where t.a = u.x)",
            vec![t],
        ),
        // Whether the right side has a null matters.
        (
            "select u.y from u where u.x not in (select t.a from t)",
            vec![],
        ),
        // Each row of a side makes a volatile call.
        (
            "select u.y from u join (select a, random() as r from t) t on t.a = u.x",
            vec![],
        ),
        // Not equal columns, or not columns.
        ("select u.y from u join t on t.a > u.x", vec![]),
        ("select u.y from u join t on t.a + 1 = u.x", vec![]),
        // A column of the index that the scan has a value for already.
        (
            "select u.y from u join k on k.q = u.x where k.p = 3",
            vec!["k_pkey*"],
        ),
        (
            "select u.y from u join k on k.p = 3 and k.p = u.x and k.q = length(u.y)",
            vec!["k_pkey*"],
        ),
        (
            "select u.y from u join k on k.q = u.x where k.r = 1",
            vec!["k_rq"],
        ),
        // One row by the join's columns, or many of which the scan's value keeps few.
        (
            "select u.y from u join t on t.a = u.x where t.b = 3",
            vec![t],
        ),
        (
            "select u.y from u join k on k.p = u.x where k.r = 1",
            vec![],
        ),
        // The range tests more than that a column has a value.
        (
            "select u.y from u join k on k.q = u.x where k.r = 1 and k.q > 3",
            vec![],
        ),
        // Read by a key of its own already.
        (
            "select u.y from u join t on t.b = u.x where t.a = 3",
            vec![],
        ),
    ] {
        assert_eq!(marked(sql, PlanSettings::default()), want, "{sql}");
    }
    let none = PlanSettings {
        indexscan: false,
        ..PlanSettings::default()
    };
    assert!(marked("select u.y from u join t on t.a = u.x", none).is_empty());
}

#[test]
fn without_scans_of_whole_tables_an_index_is_never_left() {
    fn kept(p: &P, into: &mut Vec<bool>) {
        match p {
            P::Keyed { only, .. } => into.push(*only),
            P::IndexScan { ordered, .. } | P::IndexProbe { ordered, .. } => into.push(*ordered),
            _ => {}
        }
        p.children().into_iter().for_each(|c| kept(c, into));
    }
    for sql in [
        "select u.y from u join t on t.b = u.x",
        "select c from t where b > 3",
        "select c from t where b in (3, 4)",
    ] {
        for seqscan in [true, false] {
            let settings = PlanSettings {
                seqscan,
                ..PlanSettings::default()
            };
            let mut all = Vec::new();
            kept(&body(sql, settings), &mut all);
            assert_eq!(all, [!seqscan], "{sql}");
        }
    }
}

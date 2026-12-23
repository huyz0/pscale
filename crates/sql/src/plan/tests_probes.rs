//! Conditions that give an index column several values: which are read by key, by which index, and
//! what is left to test. A list of constants is one array by then.

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{KeyPart, PhysicalPlan as P};
use pscale_exec::types::Datum;
use pscale_exec::types::array::ArrayRef;

use super::PlanSettings;
use super::tests::body;

fn plan(sql: &str) -> P {
    body(sql, PlanSettings::default())
}

/// The index `sql` reads by several keys, how many values each of its columns has there, and whether a filter is left.
fn probe(sql: &str) -> Option<(String, Vec<usize>, bool)> {
    match plan(sql) {
        P::IndexProbe {
            index, key, filter, ..
        } => {
            let many = |k: &KeyPart| match k {
                KeyPart::One(_) => 1,
                KeyPart::List(l) => l.len(),
                KeyPart::Array(X::Literal {
                    value: Datum::Array(a),
                    ..
                }) => ArrayRef::new(a).unwrap().len(),
                KeyPart::Array(a) => panic!("{a:?}"),
            };
            Some((index.name, key.iter().map(many).collect(), filter.is_some()))
        }
        _ => None,
    }
}

#[test]
fn several_values_of_a_column_are_read_by_its_index() {
    for (sql, index, key, filter) in [
        (
            "select c from t where a in (3, 1, 2)",
            "t_pkey",
            vec![3],
            false,
        ),
        (
            "select c from t where a in (1, 2) and c = 'x'",
            "t_pkey",
            vec![2],
            true,
        ),
        ("select c from t where b in (1, 2)", "t_b", vec![2], false),
        (
            "select c from t where a = any(array[1, 2])",
            "t_pkey",
            vec![2],
            false,
        ),
        (
            "select c from t where a = any('{1,2}')",
            "t_pkey",
            vec![2],
            false,
        ),
        (
            "select c from t where a = 1 or a = 2",
            "t_pkey",
            vec![2],
            false,
        ),
        (
            "select c from t where 1 = a or a in (2, 3) or a = 4",
            "t_pkey",
            vec![4],
            false,
        ),
        // A column of a longer key, with one value of the others at most.
        (
            "select r from k where p in (1, 2)",
            "k_pkey",
            vec![2],
            false,
        ),
        (
            "select r from k where p in (1, 2) and q = 5",
            "k_pkey",
            vec![2, 1],
            false,
        ),
        (
            "select r from k where p = 5 and q in (1, 2)",
            "k_pkey",
            vec![1, 2],
            false,
        ),
        (
            "select r from k where p in (1, 2) and q in (3, 4)",
            "k_pkey",
            vec![2],
            true,
        ),
        (
            "select r from k where p in (1, 2) and q > 3",
            "k_pkey",
            vec![2],
            true,
        ),
        // The type whose operators a varchar has.
        (
            "select m from n where c = '10/8' and v in ('a', 'b')",
            "n_pkey",
            vec![1, 2],
            false,
        ),
    ] {
        assert_eq!(probe(sql), Some((index.into(), key, filter)), "{sql}");
    }
}

#[test]
fn one_value_comes_before_several_and_several_before_a_range() {
    // As many columns: the one with one value.
    let p = plan("select q from k where p in (1, 2) and r = 5");
    assert!(
        matches!(&p, P::IndexScan { index, filter: Some(_), .. } if index.name == "k_rq"),
        "{p:?}"
    );
    assert_eq!(
        probe("select c from t where a in (1, 2) and b > 5"),
        Some(("t_pkey".into(), vec![2], true))
    );
    assert_eq!(
        probe("select c from t where a > 5 and b in (1, 2)"),
        Some(("t_b".into(), vec![2], true))
    );
    // But a row at most for each value comes before both.
    let by_key = probe("select c from t where a in (1, 2) and b = 5");
    assert_eq!(by_key, Some(("t_pkey".into(), vec![2], true)));
    // One row by its key, whatever else is tested.
    let p = plan("select c from t where a = 1 and b in (1, 2)");
    assert!(matches!(&p, P::PkGet { .. }), "{p:?}");
    let p = plan("select c from t where a = 1 and a in (1, 2)");
    assert!(
        matches!(
            &p,
            P::PkGet {
                filter: Some(_),
                ..
            }
        ),
        "{p:?}"
    );
}

#[test]
fn a_condition_that_other_rows_can_meet_reads_the_table() {
    for sql in [
        "select c from t where a not in (1, 2)",
        "select c from t where a <> any(array[1, 2])",
        "select c from t where a = all(array[1, 2])",
        "select c from t where a > any(array[1, 2])",
        "select c from t where a = 1 or b = 2",
        "select c from t where a = 1 or a > 5",
        "select c from t where a = 1 or a not in (1, 2)",
        "select c from t where a = 1 or a = any(array[1, b])",
        "select c from t where a = 1 or c = 'x'",
        // Each row has other values.
        "select c from t where a in (1, b)",
        "select c from t where a in (1, random(1, 9))",
        "select c from t where a = any(array[1, b])",
        "select c from t where a = 1 or a = b",
        // Values of another type than the column's.
        "select c from t where a = any(array[1, 2]::int8[])",
        "select c from t where a in (1, 2::int8)",
        // Not a column.
        "select c from t where a + 1 in (1, 2)",
        "select c from t where 1 = any(array[1, 2])",
    ] {
        assert_eq!(probe(sql), None, "{sql}");
        let scans = |p: &P| matches!(p, P::SeqScan { .. });
        assert!(
            scans(&plan(sql)) || sql.contains("where 1 ="),
            "{sql}: {:?}",
            plan(sql)
        );
    }
    let off = PlanSettings {
        indexscan: false,
        ..PlanSettings::default()
    };
    let p = body("select c from t where a in (1, 2)", off);
    assert!(
        matches!(
            &p,
            P::SeqScan {
                filter: Some(_),
                ..
            }
        ),
        "{p:?}"
    );
}

#[test]
fn the_values_are_those_written() {
    let p = plan("select c from t where a = 7 or a in (9, null)");
    let P::IndexProbe { key, .. } = &p else {
        panic!("{p:?}")
    };
    let [KeyPart::List(l)] = &key[..] else {
        panic!("{key:?}")
    };
    let of = |x: &X| match x {
        X::Literal { value, .. } => value.clone(),
        x => panic!("{x:?}"),
    };
    let got: Vec<_> = l.iter().map(of).collect();
    assert_eq!(got, [Datum::Int4(7), Datum::Int4(9), Datum::Null]);
}

//! What an index could do for a scan, by its filter and what the index it reads stands for.

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{PhysicalPlan as P, SortKey, TableRef};
use pscale_exec::scalar::session::{Passing, Served};
use pscale_exec::types::Field;

use super::paths::and;
use super::{PlanSettings, advise, plan_with};
use crate::{MemCatalog, Settings, bind_sql};

/// The filter of a scan of a table without indexes for the condition, and the table's columns.
fn filter(condition: &str) -> (X, Vec<Field>) {
    let mut c = MemCatalog::new();
    let columns = "a int, b int, c int, d int, e int, s text, v varchar(3), j json, d8 tsvector, id int primary key";
    c.apply_ddl(&format!("create table t ({columns})")).unwrap();
    let sql = format!("select id from t where {condition}");
    let b = bind_sql(&c, &Settings::default(), &sql, &[]).unwrap();
    let mut p = plan_with(&b, &PlanSettings::default()).unwrap().root;
    loop {
        p = match p {
            P::Project { input, .. } => *input,
            P::SeqScan { table, filter, .. } => {
                return (filter.expect("a filter"), table.columns.clone());
            }
            p => panic!("{condition}: {p:?}"),
        }
    }
}

/// Of a table with these columns, whose primary key is the last.
fn advised_of(
    held: &[X],
    filter: Option<&X>,
    columns: Vec<Field>,
    keys: &[usize],
    order: &[SortKey],
) -> Option<Served> {
    let key = vec![columns.len() - 1];
    advised_with(key, held, filter, columns, keys, order)
}

fn advised_with(
    primary_key: Vec<usize>,
    held: &[X],
    filter: Option<&X>,
    columns: Vec<Field>,
    keys: &[usize],
    order: &[SortKey],
) -> Option<Served> {
    let table = TableRef {
        id: 1,
        name: "t".into(),
        alias: None,
        primary_key,
        columns,
        short: None,
        heap: 0,
        scan: 0,
    };
    advise(&Passing {
        table: &table,
        index: None,
        held,
        filter,
        keys,
        order,
        first: 10,
    })
}

/// The columns held equal, that with a range, and how many of the filter's conditions the index does not
/// stand for.
fn advised(held: &[&str], condition: &str) -> Option<(Vec<usize>, Option<usize>, usize)> {
    let (f, columns) = filter(condition);
    let held: Vec<X> = held.iter().map(|c| filter(c).0).collect();
    let served = advised_of(&held, Some(&f), columns, &[], &[])?;
    let count = |e: &X| match e {
        X::And(v) => v.len(),
        _ => 1,
    };
    let left = served.test.as_ref().map_or(0, |t| count(&f) - count(t));
    assert_eq!(served.test.is_none(), left == 0, "{condition}");
    Some((served.equal, served.range, left))
}

#[test]
fn equal_columns_then_one_with_a_range() {
    for (condition, want) in [
        ("a = 1", (vec![0], None, 0)),
        ("1 = a", (vec![0], None, 0)),
        ("s = 'x'", (vec![5], None, 0)),
        ("v = 'x'", (vec![6], None, 0)),
        ("b = 1 and a = 2", (vec![0, 1], None, 0)),
        ("a > 1", (vec![], Some(0), 0)),
        ("a > 1 and b = 3", (vec![1], Some(0), 0)),
        ("b > 1 and a > 1 and a < 9", (vec![], Some(0), 1)),
        ("a > 1 and b > 1", (vec![], Some(0), 1)),
        ("a = 1 and s like '%x%'", (vec![0], None, 1)),
        ("a = 1 and a + b = 3 and c < 2", (vec![0], Some(2), 1)),
        // Several values for one column, and then no range.
        ("a in (1, 2)", (vec![0], None, 0)),
        ("a in (1, 2) and b < 3", (vec![0], None, 1)),
        ("a in (1, 2) and b = 3", (vec![0, 1], None, 0)),
        ("a in (1, 2) and b in (3, 4)", (vec![0], None, 1)),
        // What is said twice of a column counts once.
        ("a = 1 and a > 0", (vec![0], None, 1)),
        ("a = 1 and a in (1, 2) and b < 3", (vec![0], Some(1), 1)),
        // Four of them, the others are tested.
        (
            "e = 5 and d = 4 and c = 3 and b = 2 and a = 1",
            (vec![1, 2, 3, 4], None, 1),
        ),
        (
            "a = 1 and b = 2 and c = 3 and d = 4 and e in (1, 2)",
            (vec![0, 1, 2, 3], None, 1),
        ),
        (
            "a = 1 and b = 2 and c = 3 and d = 4 and e < 5",
            (vec![0, 1, 2, 3], Some(4), 0),
        ),
    ] {
        assert_eq!(advised(&[], condition), Some(want), "{condition}");
    }
}

#[test]
fn conditions_that_no_index_can_serve_give_none() {
    for condition in [
        "a + 1 = 2",
        "a <> 1",
        "a = b",
        "a = 1 or b = 2",
        "s like '%x'",
        "a = random()::int",
        "a not in (1, 2)",
        "j::text = 'x'",
        "a is null",
        // Of a type that no index takes.
        "d8 = 'x'",
    ] {
        assert_eq!(advised(&[], condition), None, "{condition}");
    }
}

#[test]
fn what_the_index_read_stands_for_counts_too() {
    let of = |held: &[&str], condition| advised(held, condition);
    assert_eq!(of(&["a = 1"], "b = 2"), Some((vec![0, 1], None, 0)));
    assert_eq!(
        of(&["a = 1"], "a = 2 and b = 3"),
        Some((vec![0, 1], None, 0))
    );
    assert_eq!(of(&["a = 1"], "b > 2"), Some((vec![0], Some(1), 0)));
    assert_eq!(of(&["a > 1"], "b = 2"), Some((vec![1], Some(0), 0)));
    // An index has the range already: the filter's would come after it, and find no fewer rows.
    assert_eq!(of(&["a > 1"], "b > 2"), None);
    assert_eq!(of(&["a = 1"], "s like '%x'"), None);
    assert_eq!(of(&["a in (1, 2)"], "b > 2"), None);
    assert_eq!(of(&["a in (1, 2)"], "b = 2"), Some((vec![0, 1], None, 0)));
}

#[test]
fn an_order_comes_after_what_is_equal() {
    let (a, b, id) = (0, 1, 9);
    let key = |c: usize, descending, nulls_first| SortKey {
        expr: X::Column(c),
        descending,
        nulls_first,
    };
    let (up, down) = (|c| key(c, false, false), |c| key(c, true, true));
    let (_, columns) = filter("a = 1");
    assert_eq!(&*columns[id].name, "id");
    let of = |condition: &str, order: &[SortKey]| {
        let f = (!condition.is_empty()).then(|| filter(condition).0);
        let s = advised_of(&[], f.as_ref(), columns.clone(), &[], order)?;
        assert!(!s.exact || s.ordered);
        Some((s.equal, s.range, s.ordered))
    };
    assert_eq!(of("", &[up(a)]), Some((vec![], Some(a), true)));
    assert_eq!(of("", &[down(a)]), Some((vec![], Some(a), true)));
    assert_eq!(of("b = 1", &[down(a)]), Some((vec![b], Some(a), true)));
    // The same column has a range, and another one.
    assert_eq!(of("a > 1", &[up(a)]), Some((vec![], Some(a), true)));
    assert_eq!(of("b > 1", &[up(a)]), Some((vec![], Some(b), false)));
    // For its order alone the planner takes no index that leaves a condition.
    let other = "c + 1 = 2";
    assert_eq!(of(other, &[up(a)]), None);
    let both = "c + 1 = 2 and b = 1";
    assert_eq!(of(both, &[up(a)]), Some((vec![b], Some(a), true)));
    let both = "c + 1 = 2 and a > 1";
    assert_eq!(of(both, &[up(a)]), Some((vec![], Some(a), true)));
    // What has one value orders nothing.
    let both = of("b = 1", &[down(b), up(a)]);
    assert_eq!(both, Some((vec![b], Some(a), true)));
    assert_eq!(of("b = 1", &[up(b)]), Some((vec![b], None, false)));
    // Of several values the rows come in the order of those.
    assert_eq!(of("b in (1, 2)", &[up(a)]), Some((vec![b], None, false)));
    for order in [
        &[up(a), up(b)][..],
        &[up(a), down(id)],
        &[up(a), up(id), up(b)],
        // Nulls are at the other end.
        &[key(a, false, true)],
        &[key(a, true, false)],
        &[SortKey {
            expr: and(vec![X::Column(a), X::Column(a)]).unwrap(),
            ..up(a)
        }],
    ] {
        assert_eq!(of("", order), None, "{order:?}");
    }
    // Which the key has none of.
    let first = [key(id, true, false)];
    assert_eq!(of("", &first), Some((vec![], Some(id), true)));
    // What the index that is read has tested would be left too.
    let held = [filter(other).0];
    let s = advised_of(&held, None, columns.clone(), &[], &[up(a)]);
    assert_eq!(s, None);
}

#[test]
fn entries_end_with_the_key() {
    let (a, b, id) = (0, 1, 9);
    let up = |c: usize| SortKey {
        expr: X::Column(c),
        descending: false,
        nulls_first: false,
    };
    let (_, columns) = filter("a = 1");
    let of = |key: &[usize], order: &[SortKey]| {
        let s = advised_with(key.to_vec(), &[], None, columns.clone(), &[], order)?;
        Some((s.range, s.ordered, s.exact))
    };
    assert_eq!(of(&[id], &[up(a)]), Some((Some(a), true, false)));
    // Then no other column may come between.
    assert_eq!(of(&[id], &[up(a), up(id)]), Some((Some(a), true, true)));
    // Of a key that begins with it only the rest comes after.
    assert_eq!(of(&[b, id], &[up(b), up(id)]), Some((Some(b), true, true)));
    assert_eq!(of(&[b, id], &[up(a), up(id)]), None);
}

#[test]
fn an_order_of_many_rows_is_sorted() {
    let (_, columns) = filter("a = 1");
    let table = TableRef {
        id: 1,
        name: "t".into(),
        alias: None,
        primary_key: vec![9],
        columns,
        short: None,
        heap: 0,
        scan: 0,
    };
    let order = [SortKey::asc(X::Column(0))];
    let of = |first| {
        advise(&Passing {
            table: &table,
            index: None,
            held: &[],
            filter: None,
            keys: &[],
            order: &order,
            first,
        })
    };
    assert!(of(10_000).is_some() && of(10_001).is_none());
}

#[test]
fn keys_of_a_join_are_held_equal() {
    let of = |condition: Option<&str>, keys: &[usize]| {
        let (f, columns) = filter(condition.unwrap_or("a = 1"));
        let f = condition.map(|_| &f);
        let s = advised_of(&[], f, columns, keys, &[])?;
        Some((s.equal, s.range, s.test.is_some()))
    };
    assert_eq!(of(None, &[1]), Some((vec![1], None, false)));
    assert_eq!(of(None, &[2, 1]), Some((vec![1, 2], None, false)));
    assert_eq!(of(Some("a = 1"), &[1]), Some((vec![0, 1], None, false)));
    assert_eq!(of(Some("a = 1"), &[0]), Some((vec![0], None, false)));
    // Every row passes what the index stands for of the filter.
    assert_eq!(of(Some("a > 1"), &[1]), Some((vec![1], None, true)));
    assert_eq!(of(Some("a in (1, 2)"), &[1]), Some((vec![1], None, true)));
    // `json` has no order.
    assert_eq!(of(None, &[7]), None);
}

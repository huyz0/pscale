//! What reading and looking up take, against costs worked out by hand: 0.06 a row read, 0.75 a row looked
//! up, 0.02 a row given to a join or by one, 0.01 a pair of a cross product.

use super::*;

/// A table of 10,000 rows with a unique index on column 1 and another on 2 and 3, `fixed` by conditions.
fn way(fixed: &[ColId]) -> Way {
    Way {
        read: 10_000.0,
        indexes: vec![(vec![1], true), (vec![2, 3], false)],
        fixed: fixed.to_vec(),
    }
}

fn is(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-9, "{got} want {want}");
}

#[test]
fn a_table_is_read_whole_unless_its_own_conditions_find_few_rows() {
    is(way(&[]).alone(50.0), 600.0);
    is(way(&[2]).alone(50.0), 37.5);
    is(way(&[2]).alone(1_000.0), 600.0);
    // An index does not find what only its second column tells.
    is(way(&[3]).alone(50.0), 600.0);
}

#[test]
fn one_row_at_most_has_the_values_of_a_unique_index() {
    assert!(way(&[]).has_one(&[1]) && way(&[1]).has_one(&[]) && way(&[]).has_one(&[2, 1]));
    assert!(!way(&[]).has_one(&[2]) && !way(&[3]).has_one(&[2]) && !way(&[]).has_one(&[]));
}

#[test]
fn a_column_with_a_unique_index_has_a_value_for_each_row() {
    assert_eq!(way(&[]).values(1), Some(10_000.0));
    assert!([2, 3, 4].iter().all(|c| way(&[1]).values(*c).is_none()));
}

#[test]
fn rows_are_looked_up_by_the_keys_of_another_side() {
    // Three keys that have a hundred rows, all of which pass.
    let by = |w: Way, by: &[ColId], sides, joined| w.by_key(by, sides, joined);
    let cost = |w, c: &[ColId], sides, joined| by(w, c, sides, joined).unwrap();
    is(cost(way(&[]), &[2], (3.0, 1e4), (100.0, 0.5)), 75.0);
    // A tenth of those looked up pass a condition that the index does not tell.
    is(cost(way(&[]), &[2], (3.0, 1e3), (100.0, 0.5)), 750.0);
    // Too few joined to tell how many those are: a thousandth of all pairs.
    is(cost(way(&[]), &[2], (3.0, 1e3), (5.0, 0.001)), 22.5);
    is(cost(way(&[]), &[2], (3.0, 1e3), (10.0, 0.001)), 75.0);
    // Each key is looked up, found or not.
    is(cost(way(&[]), &[2], (200.0, 1e4), (100.0, 0.5)), 150.0);
    // One row for each value of a unique index.
    is(cost(way(&[]), &[1], (3.0, 1e3), (100.0, 0.5)), 2.25);
    // The index tells the condition too: what it finds passes.
    is(cost(way(&[2]), &[3], (3.0, 1e3), (100.0, 0.5)), 75.0);
    // No index begins with the column.
    assert_eq!(by(way(&[]), &[3], (3.0, 1e3), (100.0, 0.5)), None);
    assert_eq!(by(way(&[1]), &[4], (3.0, 1e3), (100.0, 0.5)), None);
    // A batch of keys, and no more.
    is(cost(way(&[]), &[1], (2_048.0, 1e4), (1.0, 1.0)), 1_536.0);
    assert_eq!(by(way(&[]), &[1], (2_049.0, 1e4), (1.0, 1.0)), None);
}

#[test]
fn a_join_takes_what_it_is_given_and_gives() {
    is(joined(100.0, 10.0, 5.0), 2.4);
    is(paired(1_000.0, 5.0), 10.1);
}

#[test]
fn a_range_or_a_long_other_side_goes_left() {
    let other = |read| Way {
        read,
        ..Way::default()
    };
    assert!(way(&[2]).goes_left(None) && !way(&[]).goes_left(None));
    assert!(!way(&[]).goes_left(Some(&other(131_072.0))));
    assert!(way(&[]).goes_left(Some(&other(131_073.0))));
}

#[test]
fn pairs_are_priced_by_their_most_unless_counted_and_harmless() {
    is(pairs((2.0, 3.0), 500.0, true), 6.0);
    is(pairs((2.0, 3.0), 500.0, false), 500.0);
    is(pairs((2.0, 3.0), 1_048_576.0, true), 6.0);
    is(pairs((2.0, 3.0), 1_048_577.0, true), 1_048_577.0);
}

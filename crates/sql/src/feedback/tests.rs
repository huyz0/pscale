//! The counts kept, and what pieces are found by.

use super::*;

fn key(exact: u64, loose: u64) -> Key {
    Key { exact, loose }
}

fn of(sizes: &[f64]) -> Of<'_> {
    let product = None;
    Of { sizes, product }
}

#[test]
fn a_piece_gives_the_median_of_its_last_counts() {
    let h = History::default();
    assert!(h.is_empty());
    let k = key(1, 1);
    assert_eq!(h.rows(k, &of(&[1e4])), None);
    for (rows, median) in [
        (10.0, 10.0),
        (30.0, 30.0),
        (900.0, 30.0),
        (20.0, 30.0),
        (20.0, 20.0),
    ] {
        h.note(k, false, true, rows, &of(&[1e4]));
        assert_eq!(h.rows(k, &of(&[1e4])), Some(median), "{rows}");
    }
    // The sixth takes the place of the first.
    h.note(k, false, true, 800.0, &of(&[1e4]));
    assert_eq!(h.rows(k, &of(&[1e4])), Some(30.0));
    assert_eq!(h.len(), 1);
}

#[test]
fn rows_grow_with_the_largest_table_until_one_is_another() {
    let h = History::default();
    let k = key(1, 1);
    h.note(k, false, true, 100.0, &of(&[1e3, 1e5]));
    assert_eq!(h.rows(k, &of(&[1e3, 3e5])), Some(300.0));
    assert_eq!(h.rows(k, &of(&[3e3, 1e5])), Some(100.0));
    for sizes in [[1e3, 4e5], [4e3, 1e5], [250.0, 1e5], [1e3, 2.5e4]] {
        assert_eq!(h.rows(k, &of(&sizes)), None, "{sizes:?}");
    }
    // The tables are other ones now: what was counted before is gone.
    h.note(k, false, true, 7.0, &of(&[1e3, 1e6]));
    assert_eq!(h.rows(k, &of(&[1e3, 1e6])), Some(7.0));
    assert_eq!(h.rows(k, &of(&[1e3, 1e5])), None);
}

#[test]
fn constants_have_counts_of_their_own_only_if_these_differ() {
    let h = History::default();
    h.note(key(1, 9), false, true, 100.0, &of(&[1e4]));
    h.note(key(2, 9), false, true, 110.0, &of(&[1e4]));
    assert_eq!(h.len(), 1);
    // Another one is as the rest until it is counted.
    assert_eq!(h.rows(key(3, 9), &of(&[1e4])), Some(110.0));
    h.note(key(3, 9), false, true, 5_000.0, &of(&[1e4]));
    assert_eq!(h.len(), 2);
    assert_eq!(h.rows(key(3, 9), &of(&[1e4])), Some(5_000.0));
    assert_eq!(h.rows(key(1, 9), &of(&[1e4])), Some(110.0));
}

#[test]
fn a_whole_count_goes_before_a_sample_and_that_before_other_constants() {
    let h = History::default();
    h.note(key(1, 9), true, true, 1_000.0, &of(&[1e4]));
    assert_eq!(h.rows(key(1, 9), &of(&[1e4])), Some(1_000.0));
    h.note(key(1, 9), false, true, 1.0, &of(&[1e4]));
    assert_eq!(h.rows(key(1, 9), &of(&[1e4])), Some(1.0));
    h.note(key(2, 9), true, true, 5_000.0, &of(&[1e4]));
    assert_eq!(h.rows(key(2, 9), &of(&[1e4])), Some(5_000.0));
}

#[test]
fn it_is_bounded_and_keeps_what_is_used() {
    let h = History::default();
    for k in 0..3 * PIECES as u64 {
        h.note(key(k * 7919, k * 7919), false, true, k as f64, &of(&[1e4]));
        assert!(h.rows(key(0, 0), &of(&[1e4])).is_some(), "{k}");
    }
    assert_eq!(h.len(), PIECES);
}

#[test]
fn few_rows_are_never_off() {
    assert!(!is_off(0.0, 10.0, 4.0) && !is_off(1.0, 39.0, 4.0));
    assert!(is_off(1.0, 40.0, 4.0) && is_off(40.0, 1.0, 4.0));
    assert!(is_off(100.0, 400.0, 4.0) && !is_off(100.0, 399.0, 4.0));
}

#[test]
fn a_join_gives_a_share_of_its_relations_with_other_constants() {
    let h = History::default();
    let sizes = [1e3, 1e5];
    let of = |all: f64| Of {
        sizes: &sizes,
        product: Some(all),
    };
    // One row of a thousand, joined to all of the other: a hundred partners.
    h.note(key(1, 9), false, true, 100.0, &of(1.0 * 1e5));
    let rows = |exact: u64, all: f64| h.rows(key(exact, 9), &of(all)).unwrap().round();
    assert_eq!([rows(1, 1e5), rows(2, 900.0 * 1e5)], [100.0, 90_000.0]);
    // These have more partners than that tells.
    h.note(key(3, 9), false, true, 20_000.0, &of(10.0 * 1e5));
    assert_eq!([rows(3, 1e6), rows(3, 1.0)], [20_000.0; 2]);
    // With twice the keys, and as many rows, each has half of them.
    let sizes = [2e3, 1e5];
    let of = Of {
        sizes: &sizes,
        product: Some(1e5),
    };
    let share = h.rows(key(2, 9), &of).unwrap();
    assert!((share - 1_000.0).abs() < 1.0, "{share}");
}

#[test]
fn a_smaller_table_is_the_same_until_a_quarter() {
    let h = History::default();
    h.note(key(1, 1), false, true, 100.0, &of(&[1e3]));
    assert_eq!(h.rows(key(1, 1), &of(&[300.0])), Some(30.0));
    // One with no rows counts as one with a row.
    h.note(key(2, 2), false, true, 0.0, &of(&[0.0]));
    assert_eq!(h.rows(key(2, 2), &of(&[3.0])), Some(0.0));
}

//! Key ranges against the comparisons they stand for, over random two-column keys.

use std::collections::BTreeMap;
use std::ops::Bound;

use proptest::prelude::*;
use pscale_catalog::key;
use pscale_exec::ops::KeyEnd;
use pscale_exec::types::{Datum, Numeric, TypeKind};

fn datum(v: Option<i32>) -> Datum {
    v.map_or(Datum::Null, Datum::Int4)
}

type Row = (Option<i32>, Option<i32>);

fn stored(rows: &[Row], table: u32) -> BTreeMap<Vec<u8>, Row> {
    let mut keys = BTreeMap::new();
    for &(a, b) in rows {
        let mut k = Vec::new();
        key::begin(&mut k, 9, table, 1);
        key::push(&mut k, &datum(a)).unwrap();
        key::push(&mut k, &datum(b)).unwrap();
        keys.insert(k, (a, b));
    }
    keys
}

/// A test of the second column: a bound and whether it is inclusive.
type End = Option<(i32, bool)>;

fn small() -> impl Strategy<Value = Option<i32>> {
    prop_oneof![1 => Just(None), 5 => (-3..4).prop_map(Some)]
}

fn end() -> impl Strategy<Value = End> {
    proptest::option::of((-3..4, any::<bool>()))
}

/// The rows in `r`, in key order.
fn within(keys: &BTreeMap<Vec<u8>, Row>, r: key::KeyRange) -> Vec<Row> {
    let (Bound::Included(s) | Bound::Excluded(s), Bound::Included(e) | Bound::Excluded(e)) = &r
    else {
        panic!("a range of one table has two ends")
    };
    if s >= e {
        return Vec::new();
    }
    keys.range(r).map(|(_, r)| *r).collect()
}

fn above(v: Option<i32>, lo: End) -> bool {
    lo.is_none_or(|(l, inc)| v.is_some_and(|v| v > l || (inc && v == l)))
}

fn below(v: Option<i32>, hi: End) -> bool {
    hi.is_none_or(|(h, inc)| v.is_some_and(|v| v < h || (inc && v == h)))
}

proptest! {
    #[test]
    fn a_range_holds_the_rows_its_tests_keep(
        rows in proptest::collection::vec((small(), small()), 0..40),
        eq in proptest::option::of(-3..4),
        lo in end(),
        hi in end(),
    ) {
        let mut keys = stored(&rows, 5);
        // The neighbours' rows are never in it.
        keys.extend(stored(&rows, 4));
        keys.extend(stored(&rows, 6));
        // `a = eq AND b > lo AND b < hi`, or without `eq` the same tests on `a`; an end without
        // a test of its own is the equal prefix, inclusive, as the planner writes it.
        let values = |e: End| -> Vec<Datum> {
            eq.into_iter().chain(e.map(|e| e.0)).map(Datum::Int4).collect()
        };
        let (l, h) = (values(lo), values(hi));
        let bound = |v: &'static [Datum], e: End| {
            (!v.is_empty()).then_some(KeyEnd { values: v, inclusive: e.is_none_or(|e| e.1) })
        };
        let (l, h): (&'static [Datum], &'static [Datum]) = (l.leak(), h.leak());
        let mut prefix = Vec::new();
        key::begin(&mut prefix, 9, 5, 1);
        let got = within(&keys, key::range(&prefix, bound(l, lo), bound(h, hi)).unwrap());
        let own = stored(&rows, 5);
        let want: Vec<Row> = own
            .values()
            .copied()
            .filter(|&(a, b)| match eq {
                Some(e) => a == Some(e) && above(b, lo) && below(b, hi),
                None => above(a, lo) && below(a, hi),
            })
            .collect();
        prop_assert_eq!(got, want);
        prop_assert_eq!(within(&keys, key::all(&prefix)).len(), own.len());
    }
}

#[test]
fn ends_that_differ_before_their_last_column_are_refused() {
    let end = |values| {
        Some(KeyEnd {
            values,
            inclusive: true,
        })
    };
    let open = |values| {
        Some(KeyEnd {
            values,
            inclusive: false,
        })
    };
    let (a, b) = (Datum::Int4(1), Datum::Int4(2));
    let (ab, bb) = ([a.clone(), b.clone()], [b.clone(), b.clone()]);
    for (lo, hi) in [
        (end(&ab), None),
        (None, end(&ab)),
        (end(&ab), end(&bb)),
        (end(&ab), end(&bb[..1])),
        (end(&ab), open(&ab[..1])),
        (open(&ab[..1]), end(&ab)),
    ] {
        let e = key::range(b"p", lo, hi).unwrap_err();
        assert_eq!(e.state.code(), "0A000");
    }
}

#[test]
fn a_string_with_a_zero_byte_is_no_key() {
    let e = key::push(&mut Vec::new(), &Datum::Text("a\0b".into())).unwrap_err();
    assert_eq!(e.state.code(), "XX001");
}

type AsKey = fn(&str) -> Datum;

/// A string as each type a key may hold it in, and the longest one a key takes: the padding of
/// `char(n)` needs no room, the end of a `bytea` two bytes.
const STRINGS: [(AsKey, usize); 3] = [
    (|s| Datum::Text(s.into()), ROOM),
    (
        |s| Datum::Bpchar(format!("{s}{}", " ".repeat(key::MAX)).into()),
        ROOM,
    ),
    (|s| Datum::Bytea(s.as_bytes().into()), ROOM - 1),
];
const ROOM: usize = key::MAX - key::PREFIX - 2;

#[test]
fn a_key_past_the_limit_is_refused() {
    let mut k = Vec::new();
    key::begin(&mut k, 9, 5, 0);
    let mut refused = |longer: Datum| {
        k.truncate(key::PREFIX);
        let e = key::push(&mut k, &longer).unwrap_err();
        assert_eq!(e.state.code(), "54000");
        assert_eq!(
            e.message,
            format!("index row size {} exceeds the maximum 8192", key::MAX)
        );
    };
    for (string, room) in STRINGS {
        refused(string(&"x".repeat(room + 1)));
    }
    // A zero byte takes two.
    refused(Datum::Bytea(
        format!("{}\0", "x".repeat(ROOM - 2)).as_bytes().into(),
    ));
    for (string, room) in STRINGS {
        k.truncate(key::PREFIX);
        key::push(&mut k, &string(&"x".repeat(room))).unwrap();
        assert_eq!(k.len(), key::MAX);
    }
}

/// No stored key is as long as a value may be that rows are compared with.
#[test]
fn a_longer_value_still_bounds_a_range() {
    for (string, room) in STRINGS {
        longer_value_bounds(string, room);
    }
}

fn longer_value_bounds(text: AsKey, room: usize) {
    let mut prefix = Vec::new();
    key::begin(&mut prefix, 9, 5, 0);
    let stored = |s: &str| {
        let mut k = prefix.clone();
        key::push(&mut k, &text(s)).unwrap();
        k
    };
    let rows = [
        "a".into(),
        "a".repeat(room),
        "b".into(),
        "x".repeat(room),
        "y".into(),
    ];
    let keys: BTreeMap<Vec<u8>, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, s): (_, &String)| (stored(s), i))
        .collect();
    for c in ["a", "x", "z"] {
        let long = [text(&c.repeat(1 << 20))];
        let mut k = prefix.clone();
        assert!(!key::find(&mut k, &long).unwrap());
        for inclusive in [false, true] {
            let end = Some(KeyEnd {
                values: &long,
                inclusive,
            });
            let held = |r: key::KeyRange| -> Vec<usize> {
                assert!(k.len() < 2 * key::MAX);
                keys.range(r).map(|(_, i)| *i).collect()
            };
            let below = rows
                .iter()
                .filter(|r| r.as_str() < c || r.starts_with(c))
                .count();
            assert_eq!(
                held(key::range(&prefix, None, end).unwrap()),
                (0..below).collect::<Vec<_>>(),
                "{c}"
            );
            assert_eq!(
                held(key::range(&prefix, end, None).unwrap()),
                (below..5).collect::<Vec<_>>(),
                "{c}"
            );
            assert_eq!(
                held(key::range(&prefix, end, end).unwrap()),
                Vec::<usize>::new(),
                "{c}"
            );
        }
    }
    let mut k = prefix.clone();
    assert!(key::find(&mut k, &[text(&rows[1])]).unwrap());
    assert_eq!(k, stored(&rows[1]));
    // The longest key that is stored is in the range that begins with it.
    let longest = [text(&rows[3])];
    let from = |inclusive| {
        let values = &longest;
        let r = key::range(&prefix, Some(KeyEnd { values, inclusive }), None).unwrap();
        keys.range(r).map(|(_, i)| *i).collect::<Vec<_>>()
    };
    assert_eq!((from(true), from(false)), (vec![3, 4], vec![4]));
    let to = |inclusive| {
        let values = &longest;
        let r = key::range(&prefix, None, Some(KeyEnd { values, inclusive })).unwrap();
        keys.range(r).map(|(_, i)| *i).collect::<Vec<_>>()
    };
    assert_eq!((to(true), to(false)), (vec![0, 1, 2, 3], vec![0, 1, 2]));
}

#[test]
fn the_longest_numerics_come_back() {
    for mantissa in [i128::MIN, i128::MAX] {
        for scale in [0, 1, 39, 16_383] {
            let v = Numeric { mantissa, scale };
            let mut k = Vec::new();
            key::push(&mut k, &Datum::Numeric(v)).unwrap();
            assert_eq!(
                key::take(TypeKind::Numeric, &k).unwrap(),
                (Datum::Numeric(v), &[][..])
            );
        }
    }
    // 2^127 is one past the greatest.
    let mut k = Vec::new();
    let v = Numeric {
        mantissa: i128::MIN,
        scale: 0,
    };
    key::push(&mut k, &Datum::Numeric(v)).unwrap();
    k[1..].iter_mut().for_each(|b| *b = !*b);
    k[1] = 4;
    let e = key::take(TypeKind::Numeric, &k).unwrap_err();
    assert_eq!(e.state.code(), "XX001");
}

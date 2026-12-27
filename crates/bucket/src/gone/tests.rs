use super::*;
use pscale_clock::Timestamp;

fn ts(t: u64) -> Timestamp {
    Timestamp::from_u64(t)
}

fn range(a: &str, b: &str) -> KeyRange {
    KeyRange::new(a.as_bytes(), b.as_bytes())
}

/// The stretches of all keys, for a snapshot at `t`.
fn seen(g: &Gone, t: u64) -> Vec<KeyRange> {
    let (mut out, mut from) = (Vec::new(), KeyRange::all());
    while let Some(r) = g.first_in(&from, ts(t), |_| true) {
        from.start = r.end.clone().unwrap();
        out.push(r);
    }
    out
}

#[test]
fn stretches_that_touch_become_one() {
    let mut g = Gone::default();
    g.note(range("x", "x"), ts(1), 10);
    assert!(g.is_empty());
    g.note(range("b", "d"), ts(5), 10);
    g.note(range("f", "h"), ts(3), 10);
    assert_eq!(seen(&g, 5), [range("b", "d"), range("f", "h")]);
    assert_eq!(seen(&g, 4), [range("f", "h")], "only for later snapshots");
    g.note(range("d", "f"), ts(4), 10);
    assert_eq!(seen(&g, 5), [range("b", "h")]);
    assert_eq!(seen(&g, 4), []);
    g.note(range("a", "c"), ts(1), 10);
    g.note(range("c", "d"), ts(1), 10);
    assert_eq!(seen(&g, 5), [range("a", "h")]);
    // Neither keys nor an end.
    g.note(range("z", "y"), ts(1), 10);
    let endless = KeyRange {
        start: b"x".to_vec(),
        end: None,
    };
    g.note(endless, ts(1), 10);
    assert_eq!(seen(&g, 5), [range("a", "h")]);
    g.clear();
    assert!(g.is_empty());
}

#[test]
fn a_put_cuts_its_stretch_in_two() {
    let mut g = Gone::default();
    g.put(b"c");
    g.note(range("b", "f"), ts(5), 100);
    g.put(b"a");
    g.put(b"f");
    assert_eq!(seen(&g, 5), [range("b", "f")], "not in it");
    g.put(b"d");
    assert_eq!(seen(&g, 5), [range("b", "d"), range("d\0", "f")]);
    let passed = |g: &Gone| g.0.values().map(|s| s.passed).collect::<Vec<_>>();
    assert_eq!(passed(&g), [88, 12], "most lay before it");
    // Rows put behind one another leave no train of short ones.
    let mut long = Gone::default();
    long.note(range("a", "z"), ts(5), 100);
    (b'b'..b'y').for_each(|k| long.put(&[k]));
    assert_eq!(passed(&long), [88, 11, 1]);
    g.put(b"b");
    g.put(b"d\0");
    assert_eq!(seen(&g, 5), [range("b\0", "d"), range("d\0\0", "f")]);
    let mut g = Gone::default();
    g.note(range("b", "b\0"), ts(5), 10);
    g.put(b"b");
    assert!(g.is_empty());
}

#[test]
fn only_the_part_in_the_range_that_is_usable_is_found() {
    let mut g = Gone::default();
    g.note(range("b", "d"), ts(5), 10);
    g.note(range("f", "h"), ts(5), 10);
    let find = |r: KeyRange| g.first_in(&r, ts(5), |_| true);
    assert_eq!(find(range("a", "b")), None);
    assert_eq!(find(range("a", "c")), Some(range("b", "c")));
    assert_eq!(find(range("b", "z")), Some(range("b", "d")));
    assert_eq!(find(range("c", "z")), Some(range("c", "d")));
    assert_eq!(find(range("d", "f")), None);
    assert_eq!(find(range("d", "z")), Some(range("f", "h")));
    assert_eq!(find(range("h", "z")), None);
    for (a, b) in [("c", "c"), ("c", "b"), ("g", "c"), ("z", "a")] {
        assert_eq!(find(range(a, b)), None, "no key is in it");
    }
    let not_first = |r: &KeyRange| r.start != b"b";
    let got = g.first_in(&KeyRange::all(), ts(5), not_first);
    assert_eq!(got, Some(range("f", "h")));
}

#[test]
fn the_one_that_saves_least_goes_first() {
    let mut g = Gone::default();
    let of = |i: usize| range(&format!("{i:03}a"), &format!("{i:03}c"));
    for i in 0..MOST {
        g.note(of(i), ts(1), if i == 7 { 99 } else { 100 });
    }
    assert_eq!(seen(&g, 1).len(), MOST);
    g.note(of(MOST), ts(1), 100);
    let all = seen(&g, 1);
    assert!(all.len() == MOST && !all.contains(&of(7)) && all.contains(&of(8)));
    // A cut makes two of half as many.
    g.put(b"020b");
    let all = seen(&g, 1);
    assert_eq!(all.len(), MOST);
    assert_eq!(
        all.iter().filter(|r| r.start.starts_with(b"020")).count(),
        1
    );
}

#[test]
fn a_trail_notes_no_more_than_are_kept() {
    let mut t = Trail::default();
    t.note_from(1);
    let mut noted = 0;
    for k in 0..2 * MOST as u8 {
        t.pass(1, &[k, 0], Bound::Unbounded);
        noted += usize::from(t.row(&[k, 1]).is_some());
    }
    assert_eq!(noted, MOST);
}

#[test]
fn the_next_stretch_after_a_key_is_found() {
    let mut g = Gone::default();
    assert_eq!(g.next_after(b"a"), None);
    g.note(range("b", "d"), ts(5), 10);
    g.note(range("f", "h"), ts(3), 10);
    for (key, found) in [
        ("a", 0),
        ("b", 0),
        ("c", 0),
        ("d", 1),
        ("f", 1),
        ("g", 1),
        ("h", 2),
    ] {
        let all = [(range("b", "d"), ts(5)), (range("f", "h"), ts(3))];
        assert_eq!(
            g.next_after(key.as_bytes()),
            all.get(found).cloned(),
            "{key}"
        );
    }
}

#[test]
fn a_trail_notes_where_many_were_passed() {
    let mut t = Trail::default();
    t.pass(100, b"b", Bound::Included(b"a"));
    assert_eq!(t.row(b"c"), None, "nothing is worth it");
    let mut t = Trail::default();
    t.note_from(10);
    t.pass(9, b"b", Bound::Included(b"a"));
    assert_eq!(t.row(b"c"), None, "too few");
    // From here on it knows only where it was when it had passed some.
    for k in 0..12u8 {
        t.pass(1, &[b'd', k], Bound::Included(b"a"));
    }
    assert_eq!(t.row(b"e"), Some((KeyRange::new(&[b'd', 7, 0], b"e"), 12)));
    t.pass(6, b"f", Bound::Included(b"a"));
    assert_eq!(t.row(b"g"), None);
    t.pass(4, b"h", Bound::Included(b"a"));
    assert_eq!(t.row(b"i"), None, "a row in between");
    // Beside one that is known half as many do, before it or after.
    t.pass(2, b"j", Bound::Included(b"a"));
    t.around(b"k");
    t.pass(3, b"m", Bound::Included(b"a"));
    assert_eq!(t.row(b"n"), Some((range("k", "n"), 5)));
    t.around(b"o");
    t.pass(4, b"p", Bound::Included(b"a"));
    assert_eq!(t.row(b"q"), None);
    // The first row of all: nothing lies before it but what was passed.
    let mut t = Trail::default();
    t.note_from(10);
    t.pass(10, b"b", Bound::Included(b"a"));
    assert_eq!(t.row(b"c"), Some((range("a", "c"), 10)));
    let mut t = Trail::default();
    t.note_from(1);
    t.pass(1, b"b", Bound::Excluded(b"a"));
    assert_eq!(t.row(b"c"), Some((range("a\0", "c"), 1)));
    t.note_from(10);
    // A row that the files' side was ahead of.
    t.pass(10, b"x", Bound::Included(b"a"));
    assert_eq!(t.row(b"w"), None);
}

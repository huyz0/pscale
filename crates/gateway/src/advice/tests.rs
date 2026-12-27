use super::listed::{Suggestion, Table};
use super::*;
use pscale_catalog::Note;

mod noted;
mod uses;

fn new() -> Advice {
    Advice::new(Arc::default())
}

fn served(equal: &[usize], range: Option<usize>) -> Served {
    Served {
        equal: equal.to_vec(),
        range,
        test: None,
        ordered: false,
        exact: false,
    }
}

/// One scan of `read` rows, of which an index finds `found`.
fn scan(read: u64, found: u64) -> Scanned {
    Scanned {
        read,
        found,
        ends: 1,
        keys: 1,
        looked_up: false,
    }
}

/// A scan that told once.
fn once(a: &Advice, table: u32, served: &Served, did: Scanned) {
    a.scanned(table, served, [&Scanned::default(), &did]);
}

/// What is listed for tables of `rows` rows with these indexes.
fn listed(a: &Advice, rows: u64, indexes: &[&[usize]]) -> Vec<Suggestion> {
    a.listed(|_| {
        Some(Table {
            rows,
            gone: vec![false; 10],
            indexes: indexes.iter().map(|i| (i.to_vec(), true)).collect(),
            key: vec![0],
        })
    })
}

fn columns(a: &Advice) -> Vec<(u32, Vec<usize>)> {
    let all = listed(a, 0, &[]);
    all.into_iter().map(|s| (s.table, s.columns)).collect()
}

#[test]
fn an_index_is_listed_once_it_has_saved_what_it_costs() {
    let a = new();
    // 45 ms a scan, and 185 ms to build.
    for n in 1..=5 {
        once(&a, 7, &served(&[2], None), scan(1_000_000, 10));
        assert_eq!(listed(&a, 1_000_000, &[]).len(), usize::from(n == 5), "{n}");
    }
    let of = |saved| Suggestion {
        table: 7,
        columns: vec![2],
        rows: 1_000_000,
        scans: 5,
        read: 5_000_000,
        found: 50,
        entries: 0,
        saved,
    };
    // Less ten rows looked up, and the way to the first.
    let saved = 5 * (45_000_000 - 10 * 750 - 2_000);
    assert_eq!(listed(&a, 1_000_000, &[]), [of(saved)]);
    assert!(a.listed(|_| None).is_empty(), "the table is gone");
    // To the last nanosecond.
    let most = (saved - 135_000_000) / 50;
    assert_eq!(listed(&a, most, &[]).len(), 1);
    assert_eq!(listed(&a, most + 1, &[]).len(), 0);
}

#[test]
fn rows_that_an_index_finds_cost_more_than_others() {
    let a = new();
    // At 6% it is even.
    once(&a, 7, &served(&[2], None), scan(100_000_000, 6_000_000));
    assert!(columns(&a).is_empty() && a.all.lock().unwrap().is_empty());
    once(&a, 7, &served(&[2], None), scan(100_000_000, 5_000_000));
    assert_eq!(columns(&a), [(7, vec![2])]);
    // One that keeps most would not use it.
    let before = listed(&a, 0, &[]);
    once(&a, 7, &served(&[2], None), scan(100_000_000, 100_000_000));
    assert_eq!(listed(&a, 0, &[]), before);
    // Rows that were looked up by another index.
    let more = Scanned {
        looked_up: true,
        ..scan(1_000_000, 0)
    };
    once(&a, 8, &served(&[2], None), more);
    assert_eq!(listed(&a, 0, &[])[1].saved, 1_000_000 * 750 - 2_000);
    // The way to each key of a join.
    let keyed = Scanned {
        keys: 100,
        ..scan(10_000_000, 0)
    };
    once(&a, 9, &served(&[2], None), keyed);
    assert_eq!(listed(&a, 0, &[])[2].saved, 10_000_000 * 45 - 200_000);
}

#[test]
fn writes_take_off_what_the_entries_cost() {
    let a = new();
    a.wrote(7, 5, &WriteKind::Insert);
    once(&a, 7, &served(&[2, 4], Some(5)), scan(10_000_000, 0));
    once(&a, 8, &served(&[2], None), scan(10_000_000, 0));
    let entries = || {
        let all = listed(&a, 0, &[]);
        let of = all.iter().find(|s| s.table == 7);
        of.map(|s| (s.entries, 450_000_000 - 2_000 - s.saved))
    };
    a.wrote(7, 0, &WriteKind::Insert);
    assert_eq!(entries(), Some((0, 0)));
    a.wrote(7, 10, &WriteKind::Insert);
    assert_eq!(entries(), Some((10, 10_000)));
    a.wrote(7, 10, &WriteKind::Delete);
    assert_eq!(entries(), Some((20, 20_000)));
    // An entry goes and one comes, if it has the column.
    a.wrote(7, 10, &WriteKind::Update(vec![0, 1, 3, 6]));
    assert_eq!(entries(), Some((20, 20_000)));
    a.wrote(7, 10, &WriteKind::Update(vec![0, 5]));
    assert_eq!(entries(), Some((40, 40_000)));
    a.wrote(7, 1_000_000, &WriteKind::Insert);
    assert_eq!(entries(), None);
    assert_eq!(columns(&a), [(8, vec![2])]);
}

#[test]
fn one_index_serves_all_that_it_can() {
    let of = |all: &[(&[usize], Option<usize>)]| {
        let a = new();
        for (i, (equal, range)) in all.iter().enumerate() {
            // The first saves most.
            let read = 100_000_000 - i as u64 * 1_000_000;
            once(&a, 7, &served(equal, *range), scan(read, 0));
        }
        let mut all: Vec<_> = columns(&a).into_iter().map(|c| c.1).collect();
        all.sort();
        all
    };
    assert_eq!(of(&[(&[3], None), (&[1, 3], None)]), [[3, 1]]);
    // Of two that begin otherwise the better is taken along.
    let both = of(&[(&[3], None), (&[1], None), (&[1, 3], None)]);
    assert_eq!(both, [vec![1], vec![3, 1]]);
    let three = of(&[(&[4], None), (&[2, 4], None), (&[1, 2, 4], None)]);
    assert_eq!(three, [[4, 2, 1]]);
    // A range comes after what is equal, or is of a column that the longer one has equal.
    assert_eq!(of(&[(&[3], None), (&[3], Some(1))]), [[3, 1]]);
    assert_eq!(of(&[(&[3], Some(1)), (&[1, 2, 3], None)]), [[3, 1, 2]]);
    assert_eq!(of(&[(&[], Some(2)), (&[1, 2], Some(3))]), [[2, 1, 3]]);
    assert_eq!(
        of(&[(&[], Some(2)), (&[1], Some(2))]),
        [vec![1, 2], vec![2]]
    );
    assert_eq!(of(&[(&[3], Some(1)), (&[3], Some(2))]), [[3, 1], [3, 2]]);
}

#[test]
fn the_best_comes_first_and_one_that_saves_nothing_counts_no_more() {
    let a = new();
    once(&a, 7, &served(&[1, 2], None), scan(10_000_000, 0));
    once(&a, 7, &served(&[3], None), scan(90_000_000, 0));
    once(&a, 8, &served(&[3], None), scan(90_000_000, 0));
    once(&a, 8, &served(&[3], Some(1)), scan(90_000_000, 0));
    let all = columns(&a);
    assert_eq!(all, [(8, vec![3, 1]), (7, vec![3]), (7, vec![1, 2])]);
    // Only the shorter one is asked for since.
    a.wrote(8, 90_000_000, &WriteKind::Insert);
    once(&a, 8, &served(&[3], None), scan(20_000_000, 0));
    assert_eq!(columns(&a)[1], (8, vec![3]));
}

#[test]
fn a_range_is_another_candidate_than_a_value() {
    let a = new();
    once(&a, 7, &served(&[1], None), scan(10_000_000, 0));
    once(&a, 7, &served(&[1], Some(0)), scan(10_000_000, 0));
    assert_eq!(columns(&a), [(7, vec![1, 0])]);
}

#[test]
fn sums_are_of_all_that_it_serves() {
    let a = new();
    once(&a, 7, &served(&[1], None), scan(10_000_000, 100));
    once(&a, 7, &served(&[1, 2], None), scan(20_000_000, 10));
    once(&a, 9, &served(&[1], None), scan(10_000_000, 0));
    a.wrote(7, 50, &WriteKind::Insert);
    let all = listed(&a, 0, &[]);
    let s = &all[0];
    assert_eq!((all.len(), s.table, s.scans), (2, 7, 2));
    assert_eq!((s.read, s.found, s.entries), (30_000_000, 110, 50));
}

#[test]
fn what_an_index_serves_already_is_not_listed() {
    let a = new();
    once(&a, 7, &served(&[1, 2], Some(3)), scan(100_000_000, 0));
    let is_listed = |index: &[usize]| !listed(&a, 0, &[&[0], index]).is_empty();
    for of in [&[2, 1, 3][..], &[1, 2, 3, 4]] {
        assert!(!is_listed(of), "{of:?}");
    }
    for of in [&[1, 2][..], &[1, 3, 2], &[1, 2, 4, 3], &[4, 1, 2, 3], &[1]] {
        assert!(is_listed(of), "{of:?}");
    }
}

#[test]
fn a_database_keeps_so_many_and_a_node_too() {
    let kept = Arc::<Kept>::default();
    let a = Advice::new(Arc::clone(&kept));
    for t in 0..MOST as u32 {
        once(
            &a,
            t,
            &served(&[1], None),
            scan(10_000_000 + u64::from(t), 0),
        );
    }
    once(&a, 99, &served(&[1], None), scan(5_000_000, 0));
    let tables: Vec<_> = columns(&a).into_iter().map(|c| c.0).collect();
    // The one that saved least is gone.
    assert_eq!((tables.len(), tables.contains(&0)), (MOST, false));
    assert!(tables.contains(&1) && tables.contains(&99));
    assert_eq!(kept.0.load(Relaxed), MOST);
    assert!(size_of::<Candidate>() <= 256);
    // Another database gets none once the node's are used up, but one that has some goes on.
    kept.0.store(NODE / size_of::<Candidate>(), Relaxed);
    let b = Advice::new(Arc::clone(&kept));
    once(&b, 1, &served(&[1], None), scan(10_000_000, 0));
    assert!(columns(&b).is_empty());
    kept.0.fetch_sub(1, Relaxed);
    once(&b, 1, &served(&[1], None), scan(10_000_000, 0));
    once(&b, 2, &served(&[1], None), scan(10_000_000, 0));
    assert_eq!(columns(&b), [(2, vec![1])]);
    let before = kept.0.load(Relaxed);
    drop(a);
    drop(b);
    assert_eq!(kept.0.load(Relaxed), before - MOST - 1);
}

#[test]
fn an_index_of_too_many_columns_is_no_candidate() {
    let a = new();
    once(&a, 7, &served(&[1, 2, 3, 4], Some(5)), scan(100_000_000, 0));
    once(
        &a,
        7,
        &served(&[1, 2, 3, 4, 6], Some(5)),
        scan(100_000_000, 0),
    );
    once(&a, 8, &served(&[70_000], None), scan(100_000_000, 0));
    assert_eq!(columns(&a), [(7, vec![1, 2, 3, 4, 5])]);
}

#[test]
fn a_dropped_column_takes_its_candidates_along() {
    let a = new();
    once(&a, 7, &served(&[1, 2], None), scan(100_000_000, 0));
    once(&a, 7, &served(&[1], None), scan(100_000_000, 0));
    let gone = a.listed(|_| {
        Some(Table {
            rows: 0,
            gone: vec![false, false, true],
            indexes: vec![],
            key: vec![0],
        })
    });
    assert_eq!(gone.len(), 1);
    assert_eq!((&gone[0].columns, gone[0].scans), (&vec![1], 1));
}

#[test]
fn a_scan_counts_as_what_it_did_in_all() {
    let a = new();
    let of = served(&[], Some(2));
    // Nothing in the first half has it, and all of the second.
    let half = scan(50_000_000, 0);
    let all = scan(100_000_000, 50_000_000);
    a.scanned(7, &of, [&Scanned::default(), &half]);
    assert_eq!(columns(&a), [(7, vec![2])]);
    a.scanned(7, &of, [&half, &all]);
    assert!(columns(&a).is_empty());
    let c = a.all.lock().unwrap()[0];
    assert_eq!((c.scans, c.read, c.found, c.saved), (0, 0, 0, 0));
    // The other way round it saves something at last.
    let (first, all) = (scan(1_000_000, 1_000_000), scan(100_000_000, 1_000_000));
    a.scanned(7, &of, [&Scanned::default(), &first]);
    assert_eq!(a.all.lock().unwrap()[0], c);
    a.scanned(7, &of, [&first, &all]);
    let s = &listed(&a, 0, &[])[0];
    assert_eq!((s.scans, s.read, s.found), (1, 100_000_000, 1_000_000));
    assert_eq!(s.saved, 100_000_000 * 45 - 1_000_000 * 750 - 2_000);
}

#[test]
fn an_order_that_ends_with_the_key_has_no_other_column_before_it() {
    let exact = |equal: &[usize], range| Served {
        exact: true,
        ..served(equal, range)
    };
    let a = new();
    once(&a, 7, &exact(&[], Some(2)), scan(100_000_000, 10));
    for (index, is_listed) in [
        (&[2][..], false),
        (&[2, 0], false),
        (&[2, 3], true),
        (&[2, 0, 3], true),
        (&[3, 2], true),
    ] {
        assert_eq!(
            listed(&a, 0, &[index]).len(),
            is_listed as usize,
            "{index:?}"
        );
    }
    // A longer one does not serve it, one with the same columns does.
    once(&a, 7, &served(&[2, 3], None), scan(200_000_000, 10));
    assert_eq!(columns(&a), [(7, vec![2, 3]), (7, vec![2])]);
    once(&a, 8, &exact(&[2], Some(3)), scan(100_000_000, 10));
    once(&a, 8, &served(&[2, 3], None), scan(200_000_000, 10));
    assert_eq!(columns(&a)[0], (8, vec![2, 3]));
    assert_eq!(columns(&a).len(), 3);
    // Of a key that begins with the column only the rest comes after.
    let of = |key: &[usize], index: &[usize], ends| {
        let t = Table {
            rows: 0,
            gone: vec![false; 10],
            indexes: vec![(index.to_vec(), ends)],
            key: key.to_vec(),
        };
        let mut t = Some(t);
        a.listed(|id| if id == 7 { t.take() } else { None }).len()
    };
    // Only that of the longer one is left, or both.
    assert_eq!(of(&[2, 1], &[2, 1], true), 1);
    assert_eq!(of(&[2, 1], &[2, 4], true), 2);
    // Entries of a unique index do not all end with the key.
    assert_eq!((of(&[0], &[2], true), of(&[0], &[2], false)), (1, 2));
    // Each is counted for itself.
    once(&a, 9, &exact(&[], Some(2)), scan(100_000_000, 10));
    once(&a, 9, &served(&[], Some(2)), scan(700_000_000, 10));
    let all = listed(&a, 0, &[&[2, 5]]);
    let of: Vec<_> = all.iter().filter(|s| s.table == 9).collect();
    assert_eq!((of.len(), of[0].read), (1, 100_000_000));
}

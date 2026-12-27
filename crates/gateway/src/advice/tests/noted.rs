use super::*;

/// What is due, written.
fn write(a: &Advice) -> Vec<Note> {
    let due = a.due(|t| t != 99);
    a.wrote_down(&due, true);
    Advice::notes(&due)
}

fn says(notes: &[Note]) -> Vec<(u32, &str, &str)> {
    notes
        .iter()
        .map(|n| (n.table, &*n.about, &*n.says))
        .collect()
}

/// A scan that saves so many times 45 ns, less one key.
fn saves(a: &Advice, table: u32, rows: u64) {
    once(a, table, &served(&[2], None), scan(rows, 0));
}

#[test]
fn a_candidate_is_written_when_it_has_doubled_or_halved() {
    let a = new();
    // 13.5 ms and the 2 µs of a key.
    saves(&a, 7, 300_044);
    assert!(!a.has_news() && write(&a).is_empty());
    saves(&a, 7, 45);
    assert!(a.has_news());
    assert_eq!(says(&write(&a)), [(7, "2", "2 300089 0 0 13500005")]);
    assert!(write(&a).is_empty() && !a.has_news());
    saves(&a, 7, 300_000);
    assert!(write(&a).is_empty());
    saves(&a, 7, 178);
    assert_eq!(says(&write(&a)), [(7, "2", "4 600267 0 0 27004015")]);
    // Each entry takes a microsecond off.
    a.wrote(7, 13_502, &WriteKind::Insert);
    assert!(write(&a).is_empty());
    a.wrote(7, 1, &WriteKind::Insert);
    // Below a tenth of an index it has none.
    assert_eq!(says(&write(&a)), [(7, "2", "4 600267 0 13503 13501015")]);
    a.wrote(7, 6_751, &WriteKind::Insert);
    assert_eq!(says(&write(&a)), [(7, "2", "")]);
    assert!(write(&a).is_empty());
}

#[test]
fn what_could_not_be_written_is_due_again() {
    let a = new();
    saves(&a, 7, 1_000_000);
    let due = a.due(|_| true);
    a.wrote_down(&due, false);
    assert!(a.has_news());
    assert_eq!(write(&a), Advice::notes(&due));
}

#[test]
fn notes_are_read_as_they_were_written() {
    let a = new();
    let mut exact = served(&[], Some(4));
    exact.exact = true;
    let all = [
        served(&[2], None),
        served(&[2, 5], Some(1)),
        served(&[], Some(3)),
        exact,
        served(&[1, 2, 3, 4], Some(5)),
        served(&[1, 2, 3, 4, 5], None),
    ];
    for (i, s) in all.iter().enumerate() {
        once(&a, 7, s, scan(10_000_000 + i as u64, 1));
        a.wrote(7, 1, &WriteKind::Insert);
    }
    let notes = write(&a);
    let about: Vec<_> = notes.iter().map(|n| &*n.about).collect();
    assert_eq!(about, ["2", "2,5<1", "<3", "<4!", "1,2,3,4<5", "1,2,3,4,5"]);
    let kept = Arc::<Kept>::default();
    let b = Advice::new(Arc::clone(&kept));
    b.go_on(&notes);
    let of = |a: &Advice| format!("{:?}", a.all.lock().unwrap());
    assert_eq!(of(&a), of(&b));
    assert_eq!(kept.0.load(Relaxed), 6);
    assert!(b.any.load(Relaxed) && write(&b).is_empty());
    // What is not ours, or of a later version, is passed over.
    let c = new();
    let note = |about: &str, says: &str| Note {
        table: 7,
        about: about.into(),
        says: says.into(),
    };
    c.go_on(&[
        note("1,2,3,4,5<6", "1 1 1 1 1"),
        note("a", "1 1 1 1 1"),
        note("1", "1 1 1 1"),
        note("1", "1 1 x 1 1"),
        note("65536", "1 1 1 1 1"),
    ]);
    assert_eq!(of(&c), "[]");
}

#[test]
fn the_note_of_one_that_leaves_goes() {
    let a = new();
    for t in 0..MOST as u32 {
        saves(&a, 100 + t, 1_000_000 + u64::from(t));
    }
    assert_eq!(write(&a).len(), MOST);
    saves(&a, 300, 2_000_000);
    let notes = write(&a);
    assert_eq!(
        says(&notes),
        [(100, "2", ""), (300, "2", "1 2000000 0 0 89998000")]
    );
    // It comes back before it is written that it left.
    saves(&a, 100, 3_000_000);
    saves(&a, 101, 3_000_000);
    let notes = write(&a);
    let of = |t| {
        notes
            .iter()
            .rfind(|n| n.table == t)
            .map(|n| n.says.is_empty())
    };
    assert_eq!(
        (of(100), of(101), of(102)),
        (Some(false), Some(false), Some(true))
    );
}

#[test]
fn candidates_of_a_dropped_table_go() {
    let kept = Arc::<Kept>::default();
    let a = Advice::new(Arc::clone(&kept));
    saves(&a, 98, 1_000_000);
    assert_eq!(write(&a).len(), 1);
    a.go_on(&[Note {
        table: 99,
        about: "1".into(),
        says: "1 1 1 1 90000000".into(),
    }]);
    saves(&a, 98, 1_000_100);
    let notes = write(&a);
    assert_eq!(
        says(&notes),
        [(99, "1", ""), (98, "2", "2 2000100 0 0 90000500")]
    );
    assert_eq!((kept.0.load(Relaxed), write(&a).len()), (1, 0));
}

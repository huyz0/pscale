//! What single counts say, and what is kept of a plan. How plans follow each other is tested with the
//! cache.

use super::*;

const LEAF: Piece = Piece {
    scans: 1,
    leaf: true,
};

fn part(rows: f64, tables: usize) -> Part {
    Part {
        piece: LEAF,
        atoms: Vec::new(),
        tables: vec![(20_000, 1_000.0); tables],
        leaves: Vec::new(),
        rows,
        counted: false,
    }
}

fn is(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-9, "{got} want {want}");
}

#[test]
fn work_is_what_was_read_and_given() {
    let gave = |read, looks_up| Gave {
        rows: 50,
        read,
        looks_up,
        ..Gave::default()
    };
    let work = |g| part(5.0, 1).work(&g, 1_000.0);
    is(work(gave(Some(200), false)), 200.0 * 0.06 + 1.0);
    is(work(gave(Some(20), true)), 20.0 * 0.75 + 1.0);
    // So many are not looked up: the table is read.
    is(work(gave(Some(200), true)), 1_000.0 * 0.06 + 1.0);
    is(work(gave(None, false)), 1.0);
}

#[test]
fn rows_asked_for_by_key_count_beside_what_was_thought() {
    let by_key = |rows, read| Gave {
        rows,
        read: Some(read),
        by_key: true,
        ..Gave::default()
    };
    // A half was thought: 4 of 8 more.
    let gives = |g| part(500.0, 1).gives(&g, 1_000.0);
    assert!(gives(by_key(0, 0)).is_none());
    let few = gives(by_key(1, 2)).unwrap();
    is(few.rows, 500.0);
    assert!(few.sampled && !few.is_sure);
    let none = gives(by_key(0, 63)).unwrap();
    is(none.rows, 1_000.0 * 4.0 / 71.0);
    assert!(!none.is_sure && gives(by_key(0, 64)).unwrap().is_sure);
    // One read to its end tells all, any other nothing.
    let whole = |whole| Gave {
        rows: 7,
        read: Some(9),
        whole,
        ..Gave::default()
    };
    let all = gives(whole(true)).unwrap();
    assert!(all.rows == 7.0 && all.is_sure && !all.sampled);
    assert!(gives(whole(false)).is_none());
}

#[test]
fn its_size_is_that_of_its_parts() {
    let of = |parts| Learn::new(Arc::default(), parts, 0).bytes();
    let none = of(vec![]);
    assert_eq!(none, size_of::<Learn>());
    let plain = part(1.0, 0);
    assert_eq!(of(vec![plain.clone()]) - none, size_of::<Part>());
    assert_eq!(
        of(vec![part(1.0, 3); 2]) - none,
        2 * (size_of::<Part>() + 48)
    );
    let atom = Atom {
        hash: 1,
        params: vec![1, 2, 3],
    };
    let with = Part {
        atoms: vec![Arc::new(atom.clone()), Arc::new(atom)],
        ..plain
    };
    assert_eq!(of(vec![with]) - none, size_of::<Part>() + 2 * (16 + 12));
}

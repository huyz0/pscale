use super::super::uses::Uses;
use super::*;

/// The indexes that a catalog has, by its version.
fn ids(version: u64) -> (Vec<u32>, Vec<(u32, u32)>) {
    let all = match version {
        1 => vec![20, 10],
        _ => vec![20, 30],
    };
    // One that is not looked at has a part too.
    (all, vec![(41, 20), (42, 20), (43, 99)])
}

/// A use on `day` that read these: what is to be written then, which is.
fn used(u: &Uses, day: i64, version: u64, read: &[u64]) -> Option<String> {
    u.begin();
    u.reads(read);
    let note = u.look(day, version, || ids(version))?;
    assert_eq!((note.table, &*note.about), (0, "read"));
    u.wrote_down();
    Some(note.says)
}

#[test]
fn a_day_of_use_is_written_once() {
    let u = Uses::default();
    assert_eq!(u.look(5, 1, || unreachable!()), None);
    assert_eq!(used(&u, 5, 1, &[10]).as_deref(), Some("1 5 10:1 20:1"));
    assert_eq!(used(&u, 5, 1, &[20]), None);
    assert_eq!(used(&u, 9, 1, &[]).as_deref(), Some("2 9 10:1 20:1"));
    assert_eq!(used(&u, 9, 1, &[10]), None, "a note may be a week behind");
    assert_eq!(used(&u, 10, 1, &[]).as_deref(), Some("3 10 10:2 20:1"));
    // Another catalog has another index.
    assert_eq!(used(&u, 10, 2, &[]).as_deref(), Some("3 10 20:1 30:3"));
    for day in 11..=15 {
        assert!(used(&u, day, 2, &[]).is_some());
    }
    assert_eq!(used(&u, 15, 2, &[30]), None);
    assert_eq!(used(&u, 15, 2, &[20]).as_deref(), Some("8 15 20:8 30:8"));
    assert_eq!(used(&u, 15, 2, &[20, 30]), None);
}

#[test]
fn an_index_is_unread_after_42_days_without_a_read() {
    let u = Uses::default();
    for day in 1..=43 {
        assert_eq!((u.unread(10), u.unread(20)), (None, None), "{day}");
        used(&u, day, 1, &[20]);
    }
    assert_eq!(
        (u.unread(10), u.unread(20), u.unread(30)),
        (None, None, None)
    );
    let says = used(&u, 44, 1, &[]).unwrap();
    assert_eq!((u.unread(10), u.unread(20)), (Some(43), None));
    u.reads(&[10]);
    assert_eq!(u.unread(10), None, "read since the last look");
    let again = Uses::default();
    again.go_on(&[Note {
        table: 0,
        about: "read".into(),
        says,
    }]);
    assert_eq!((again.unread(10), again.unread(20)), (Some(43), None));
    // 256 numbers apart they count as one.
    again.reads(&[266]);
    assert_eq!(again.unread(10), None);
}

#[test]
fn a_note_that_was_not_written_is_due_again() {
    let u = Uses::default();
    u.begin();
    let first = u.look(5, 1, || ids(1));
    assert!(first.is_some());
    assert!(u.has_news());
    assert_eq!(u.look(6, 1, || unreachable!()), first, "nobody used it");
    u.wrote_down();
    assert!(!u.has_news());
    assert_eq!(u.look(6, 1, || unreachable!()), None);
}

#[test]
fn a_note_of_another_version_is_passed_over() {
    for says in ["", "5", "5 x", "5 6 7", "5 6 7:x", "5 6 x:7", "5 6 "] {
        let u = Uses::default();
        u.go_on(&[Note {
            table: 0,
            about: "read".into(),
            says: says.into(),
        }]);
        assert_eq!(
            used(&u, 9, 1, &[]).as_deref(),
            Some("1 9 10:1 20:1"),
            "{says}"
        );
    }
}

#[test]
fn an_index_is_read_where_a_part_of_it_is() {
    let u = Uses::default();
    for day in 1..=44 {
        used(&u, day, 1, if day == 40 { &[42] } else { &[43] });
    }
    assert_eq!((u.unread(10), u.unread(20)), (Some(43), None));
    for day in 45..=83 {
        used(&u, day, 1, &[]);
    }
    assert_eq!(u.unread(20), Some(43));
    u.reads(&[41]);
    assert_eq!(u.unread(20), None);
}

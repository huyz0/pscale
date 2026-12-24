//! AC-62 and AC-63: SERIALIZABLE over groups of three nodes each (decision OQ-79), step by step.

mod groups;
mod serials;
mod three;

use std::ops::Bound::{Excluded, Included};

use groups::*;
use pscale_txn::{Insert, LockMode, Memory, Say, WaitPolicy};
use serials::*;
use three::*;

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

const REFUSED: Option<End> = Some(End::Aborted(TxnError::SerializationFailure));

/// Two that each write what the other read, in another group, the second asked `late` steps after the
/// first, and the messages of one of them slow: one commits, never both.
#[test]
fn of_two_that_write_what_the_other_read_one_commits() {
    let (mut firsts, mut all) = (0, 0);
    for late in 0..10 {
        for slow in 0..4 {
            for swapped in [false, true] {
                let mut s = Groups::new(2);
                let (mut a, mut b) = (Session::new(1, 2), Session::new(2, 2));
                assert_eq!(a.read(&mut s, 0, 1), Ok(Some(None)));
                s.step();
                assert_eq!(b.read(&mut s, 1, 1), Ok(Some(None)));
                assert_eq!(a.write(&mut s, 1, 1, Some(10)), Ok(Some(())));
                assert_eq!(b.write(&mut s, 0, 1, Some(20)), Ok(Some(())));
                let (mut x, mut y) = if swapped { (b, a) } else { (a, b) };
                for i in 0..80 {
                    x.commit(&mut s);
                    if i >= late {
                        y.commit(&mut s);
                    }
                    let first = x.asked;
                    let of_first =
                        |m: pscale_txn::Message| Some(m.from) == first || Some(m.to) == first;
                    s.step_with(|_, m| vec![if of_first(m) { slow } else { 0 }]);
                }
                let ends = [x.end(&s), y.end(&s)];
                let what = format!("{late} {slow} {swapped}: {ends:?}");
                let won = ends.map(|e| e == Some(End::Committed));
                assert!(won[0] != won[1], "{what}");
                assert!(ends.contains(&REFUSED), "{what}");
                (firsts, all) = (firsts + usize::from(won[0]), all + 1);
                s.kept.clear();
                s.check_clean(&[1]);
            }
        }
    }
    assert!(firsts > all / 2 && firsts < all, "{firsts} of {all}");
}

/// Its outcome lost on the way, a group that was only read in holds what was read there, under its next
/// leader too, until it hears.
#[test]
fn what_was_read_in_a_group_is_held_by_its_next_leader() {
    let mut s = Groups::new(2);
    let mut t = Session::new(1, 2);
    assert_eq!(t.read(&mut s, 1, 1), Ok(Some(None)));
    assert_eq!(t.scan(&mut s, 1, 5, 7), Ok(Some(vec![])));
    assert_eq!(t.write(&mut s, 0, 1, Some(1)), Ok(Some(())));
    assert!(t.commit(&mut s));
    let quiet = |_: &mut Groups, m: pscale_txn::Message| match m.say {
        Say::Commit(_) => vec![],
        _ => vec![0],
    };
    let first = s.leader(1).unwrap();
    while t.end(&s).is_none() {
        s.step_with(quiet);
    }
    assert_eq!(t.end(&s), Some(End::Committed));
    for led in 0..2 {
        // A later one that writes what was read has to wait, one that writes elsewhere has not.
        let mut others = vec![];
        for (n, k) in [(1, 1), (2, 6), (3, 7)] {
            let mut u = Session::new(10 * (led + 1) + n, 2);
            assert_eq!(u.write(&mut s, 1, k, Some(2)), Ok(Some(())));
            assert_eq!(u.commit(&mut s), k == 7, "{led} {k}");
            others.push(u);
        }
        // Nor has one at a lower level.
        let mut u = Session::at(RR, 10 * (led + 1), 2);
        assert_eq!(u.write(&mut s, 1, 5, Some(3)), Ok(Some(())));
        assert!(u.commit(&mut s));
        for _ in 0..20 {
            s.step_with(quiet);
        }
        assert_eq!(u.end(&s), Some(End::Committed));
        assert_eq!(others[2].end(&s), Some(End::Committed));
        if led == 0 {
            others.iter_mut().for_each(|u| u.rollback(&mut s));
            s.cut(1, first);
            while s.leader(1).is_none_or(|l| l == first) {
                s.step_with(quiet);
            }
            s.heal();
        } else {
            // It hears now.
            s.until(|s| others[..2].iter_mut().all(|u| u.commit(s)));
            s.until(|s| others[..2].iter().all(|u| u.end(s).is_some()));
            assert!(others.iter().all(|u| u.end(&s) == Some(End::Committed)));
        }
    }
    s.steps(200);
    s.kept.clear();
    s.check_clean(&[1, 5, 6, 7]);
}

/// AC-62: one that wrote nothing commits whatever others did, with nothing in any log, and one in one
/// group commits with one record.
#[test]
fn who_wrote_nothing_is_never_refused_and_one_group_is_one_record() {
    let mut s = Groups::new(2);
    let mut t = Session::new(1, 2);
    assert_eq!(t.read(&mut s, 0, 1), Ok(Some(None)));
    let mut u = Session::new(2, 2);
    assert_eq!(u.read(&mut s, 0, 2), Ok(Some(None)));
    assert_eq!(u.write(&mut s, 0, 1, Some(1)), Ok(Some(())));
    let before = s.sent.len();
    s.until(|s| u.commit(s) && u.end(s).is_some());
    assert_eq!(u.end(&s), Some(End::Committed));
    assert_eq!(s.sent.len(), before, "no message");
    // It goes on at its snapshot.
    assert_eq!(t.read(&mut s, 1, 1), Ok(Some(None)));
    assert_eq!(t.scan(&mut s, 0, 0, 9), Ok(Some(vec![])));
    assert!(t.commit(&mut s));
    assert_eq!(t.end(&s), Some(End::Committed));
    // The same, had it written: what it read is not the newest.
    let mut t = Session::new(3, 2);
    assert_eq!(t.read(&mut s, 0, 1), Ok(Some(Some(1))));
    let mut u = Session::at(RC, 4, 2);
    assert_eq!(u.write(&mut s, 0, 1, None), Ok(Some(())));
    s.until(|s| u.commit(s) && u.end(s).is_some());
    assert_eq!(t.write(&mut s, 0, 2, Some(1)), Ok(Some(())));
    assert!(t.commit(&mut s));
    assert_eq!(t.end(&s), REFUSED);
    s.kept.clear();
    s.check_clean(&[1, 2]);
}

/// AC-62: a row put into, moved into or deleted from a range that was read.
#[test]
fn a_range_that_was_read_must_be_as_it_was() {
    for (k, v, refused) in [
        (4, Some(9), true),
        (3, None, true),
        (3, Some(9), true),
        (6, Some(9), false),
        (1, Some(9), false),
    ] {
        for groups in [1, 2] {
            let mut s = Groups::new(2);
            let mut t = Session::at(RC, 1, 2);
            assert_eq!(t.write(&mut s, 0, 3, Some(1)), Ok(Some(())));
            s.until(|s| t.commit(s) && t.end(s).is_some());
            let mut t = Session::new(2, 2);
            assert_eq!(t.scan(&mut s, 0, 2, 6), Ok(Some(vec![(3, 1)])));
            assert_eq!(t.write(&mut s, groups - 1, 8, Some(1)), Ok(Some(())));
            let mut u = Session::new(3, 2);
            assert_eq!(u.write(&mut s, 0, k, v), Ok(Some(())));
            s.until(|s| u.commit(s) && u.end(s).is_some());
            assert_eq!(u.end(&s), Some(End::Committed));
            s.until(|s| t.commit(s) && t.end(s).is_some());
            let want = if refused {
                REFUSED
            } else {
                Some(End::Committed)
            };
            assert_eq!(t.end(&s), want, "{k} {v:?} {groups}");
        }
    }
}

/// One at a lower level waits for nobody once it is prepared, so an older one is waited for too: here it
/// aborts, and the one that waited goes on at once.
#[test]
fn who_is_at_a_lower_level_is_waited_for() {
    [false, true].into_iter().for_each(waited_for);
}

/// With `locks`, the group where both have a part was written in by neither but locked in by the one that
/// waits, and decides for it.
fn waited_for(locks: bool) {
    let mut s = Groups::new(2);
    let mut p = Session::at(RR, 1, 2);
    assert_eq!(p.write(&mut s, 0, 3, Some(1)), Ok(Some(())));
    assert_eq!(p.write(&mut s, 1, 1, Some(1)), Ok(Some(())));
    s.steps(2);
    let mut t = Session::new(2, 2);
    assert_eq!(t.read(&mut s, 1, 1), Ok(Some(None)));
    if locks {
        let id = t.parts[1].unwrap().id;
        let e = s.rep(1).engine().unwrap();
        let locked = e.lock_row(id, &key(7), LockMode::Update, WaitPolicy::Block);
        assert!(matches!(locked, Ok(Step::Done(_))), "{locked:?}");
        t.wrote.push(1);
    }
    assert_eq!(t.write(&mut s, 0, 2, Some(2)), Ok(Some(())));
    assert!(p.commit(&mut s));
    let theirs = p.asked;
    // It never hears that its other part is prepared, and gives up after 10 s.
    let deaf = |_: &mut Groups, m: pscale_txn::Message| match m.say {
        Say::Yes(_) if Some(m.to) == theirs => vec![],
        _ => vec![0],
    };
    // Not a time at which its question would be sent again just then.
    (0..285).for_each(|_| s.step_with(deaf));
    assert_eq!(t.commit(&mut s), !locks);
    while p.end(&s).is_none() {
        s.step_with(deaf);
        assert_eq!((t.failed, t.end(&s)), (None, None));
        t.commit(&mut s);
    }
    assert_eq!(p.end(&s), REFUSED);
    for _ in 0..15 {
        t.commit(&mut s);
        s.step_with(deaf);
    }
    assert_eq!(t.end(&s), Some(End::Committed));
}

/// The key an `INSERT` finds taken counts as read, and is refused if it was taken after the snapshot.
#[test]
fn a_key_found_taken_was_read() {
    let insert = |s: &mut Groups, t: &Session, k: u8| {
        let id = t.parts[0].expect("begun").id;
        let e = s.rep(0).engine().unwrap();
        e.insert_unique(id, &key(k), b"x", None)
    };
    let mut s = Groups::new(2);
    let put = |s: &mut Groups, n: u64, k: u8, v: Option<u8>| {
        let mut w = Session::at(RC, n, 2);
        assert_eq!(w.write(s, 0, k, v), Ok(Some(())));
        s.until(|s| w.commit(s) && w.end(s).is_some());
        assert_eq!(w.end(s), Some(End::Committed));
    };
    put(&mut s, 1, 1, Some(1));
    for (n, level) in [(10, SER), (20, RR)] {
        let mut t = Session::at(level, n, 2);
        assert_eq!(t.read(&mut s, 0, 9), Ok(Some(None)));
        put(&mut s, n + 1, 2, Some(1));
        let taken = Ok(Step::Done(Memory::Has(Insert::Exists)));
        assert_eq!(insert(&mut s, &t, 1), taken);
        let later = Err(TxnError::SerializationFailure);
        assert_eq!(
            insert(&mut s, &t, 2),
            if level == SER { later } else { taken }
        );
        put(&mut s, n + 2, 2, None);
        t.rollback(&mut s);
    }
    let mut t = Session::new(30, 2);
    assert_eq!(t.read(&mut s, 0, 9), Ok(Some(None)));
    assert_eq!(
        insert(&mut s, &t, 1),
        Ok(Step::Done(Memory::Has(Insert::Exists)))
    );
    put(&mut s, 31, 1, None);
    assert_eq!(t.write(&mut s, 0, 5, Some(1)), Ok(Some(())));
    assert!(t.commit(&mut s));
    assert_eq!(t.end(&s), REFUSED);
}

/// Reads that many threads make at once leave no trace, so none is given to who must remember it.
#[test]
fn who_remembers_reads_alone() {
    let mut s = Groups::new(1);
    for read_only in [false, true] {
        let mut t = Session::new(1 + u64::from(read_only), 1);
        t.read_only = read_only;
        let id = t.part(&mut s, 0).unwrap().unwrap();
        let e = s.rep(0).engine().unwrap();
        let view = e.view(id).unwrap();
        assert_eq!(e.is_untracked(id), read_only);
        assert_eq!(e.shared_read(id, view, &key(1)).is_some(), read_only);
    }
}

/// What a transaction read is charged at once. Below SERIALIZABLE nothing is, and at no level do the locks of
/// one group's SERIALIZABLE track it.
#[test]
fn what_was_read_is_charged() {
    let charged = |level: Isolation| {
        let mut s = Groups::new(1);
        let mut t = Session::at(level, 1, 1);
        assert_eq!(t.read(&mut s, 0, 1), Ok(Some(None)));
        let e = s.rep(0).engine().unwrap();
        assert_eq!(e.ssi_tracked(), 0);
        let begun = e.memory_bytes();
        assert_eq!(t.read(&mut s, 0, 3), Ok(Some(None)));
        s.rep(0).engine().unwrap().memory_bytes() - begun
    };
    assert!(charged(SER) > 0);
    assert_eq!(charged(RR), 0);
}

/// Writes are noted for the look at `COMMIT` only where a long range was read at SERIALIZABLE, be it in one
/// piece or many.
#[test]
fn writes_are_noted_beside_long_reads_only() {
    const ROWS: u32 = 50_000;
    let row = |i: u32| [&DB.to_be_bytes()[..], &i.to_be_bytes()].concat();
    let noted = |level: Isolation, rows: u32, piece: u32| {
        let mut s = Groups::new(1);
        let mut w = Session::at(RC, 1, 1);
        let id = w.part(&mut s, 0).unwrap().unwrap();
        for i in 0..ROWS {
            let e = s.rep(0).engine().unwrap();
            let done = e.write(id, &row(i), Some(&[1]), false);
            assert_eq!(done, Ok(Step::Done(())));
        }
        w.wrote.push(0);
        s.until(|s| w.commit(s) && w.end(s).is_some());
        let mut t = Session::at(level, 2, 1);
        let id = t.part(&mut s, 0).unwrap().unwrap();
        for from in (0..rows).step_by(piece as usize) {
            let e = s.rep(0).engine().unwrap();
            let view = e.view(id).unwrap();
            let (from, to) = (row(from), row(from + piece));
            e.note_scan(id, view, Included(&from), Excluded(&to))
                .unwrap();
        }
        t.rollback(&mut s);
        let had = s.rep(0).memory().bytes();
        let mut w = Session::at(RC, 3, 1);
        assert_eq!(w.write(&mut s, 0, 7, Some(1)), Ok(Some(())));
        s.until(|s| w.commit(s) && w.end(s).is_some());
        s.rep(0).memory().bytes() - had
    };
    let plain = noted(RR, 48_000, 48_000);
    for (level, rows, piece, is) in [
        (SER, 48_000, 48_000, true),
        (SER, 48_000, 5_000, true),
        (SER, 20_000, 5_000, false),
        (RR, 48_000, 5_000, false),
    ] {
        let held = noted(level, rows, piece);
        assert_eq!(held > plain, is, "{level:?} {rows} {piece}: {held} {plain}");
    }
}

/// One that waits for a younger one's outcome is asked again when that is known and not before: an older one
/// that prepared meanwhile would be in its way.
#[test]
fn who_waits_is_asked_again_when_that_is_over() {
    let mut s = Groups::new(2);
    let (mut v, mut p, mut u) = (Session::new(1, 2), Session::new(2, 2), Session::new(3, 2));
    for (t, k) in [(&mut v, 1), (&mut p, 2), (&mut u, 3)] {
        if k != 2 {
            assert_eq!(t.read(&mut s, 1, 9), Ok(Some(None)));
        }
        assert_eq!(t.write(&mut s, 0, k, Some(k)), Ok(Some(())));
        s.step();
    }
    assert_eq!(p.write(&mut s, 1, 9, Some(9)), Ok(Some(())));
    assert!(v.snapshot < p.snapshot && p.snapshot < u.snapshot);
    let theirs = u.parts[1];
    let deaf = |_: &mut Groups, m: pscale_txn::Message| match m.say {
        Say::Commit(_) if Some(m.to) == theirs => vec![],
        _ => vec![0],
    };
    assert!(u.commit(&mut s));
    while u.end(&s).is_none() {
        s.step_with(deaf);
    }
    assert_eq!(u.end(&s), Some(End::Committed));
    assert!(p.commit(&mut s));
    (0..10).for_each(|_| s.step_with(deaf));
    assert_eq!(p.end(&s), None);
    assert!(v.commit(&mut s));
    while v.end(&s).is_none() {
        s.step_with(deaf);
    }
    (0..10).for_each(|_| s.step_with(deaf));
    assert_eq!((v.end(&s), p.end(&s)), (Some(End::Committed), None));
    s.until(|s| p.end(s).is_some());
    assert_eq!(p.end(&s), Some(End::Committed));
}

/// Of two that write what the other read, asked at the same time, the one with the older snapshot commits.
#[test]
fn the_older_of_two_commits() {
    for swapped in [false, true] {
        let mut s = Groups::new(2);
        let (mut a, mut b) = (Session::new(1, 2), Session::new(2, 2));
        assert_eq!(a.read(&mut s, 0, 1), Ok(Some(None)));
        s.step();
        assert_eq!(b.read(&mut s, 1, 1), Ok(Some(None)));
        assert_eq!(a.write(&mut s, 1, 1, Some(10)), Ok(Some(())));
        assert_eq!(b.write(&mut s, 0, 1, Some(20)), Ok(Some(())));
        for _ in 0..80 {
            if swapped {
                b.commit(&mut s);
                a.commit(&mut s);
            } else {
                a.commit(&mut s);
                b.commit(&mut s);
            }
            s.step();
        }
        let ends = [a.end(&s), b.end(&s)];
        assert_eq!(ends, [Some(End::Committed), REFUSED], "{swapped}");
    }
}

/// `COMMIT` in the engine of one that read what is not the newest any more, and wrote nothing.
#[test]
fn the_engine_does_not_refuse_who_wrote_nothing() {
    let mut s = Groups::new(1);
    let mut t = Session::new(1, 1);
    assert_eq!(t.read(&mut s, 0, 1), Ok(Some(None)));
    let mut w = Session::new(2, 1);
    assert_eq!(w.write(&mut s, 0, 1, Some(1)), Ok(Some(())));
    s.until(|s| w.commit(s) && w.end(s).is_some());
    let l = s.leader(0).unwrap();
    let g = &mut s.g[0];
    let id = t.parts[0].unwrap().id;
    let c = g.reps[l].commit(id, &mut g.nodes[l], &mut g.hosts[l]);
    assert!(matches!(c, Ok(Commit::Done(_))), "{c:?}");
}

/// An `INSERT` taken back by a savepoint told that nobody had the key: that must have been so at the
/// snapshot, and stay so.
#[test]
fn a_key_found_free_was_read() {
    let put = |s: &mut Groups, n: u64, k: u8, v: Option<u8>| {
        let mut w = Session::new(n, 2);
        assert_eq!(w.write(s, 0, k, v), Ok(Some(())));
        s.until(|s| w.commit(s) && w.end(s).is_some());
        assert_eq!(w.end(s), Some(End::Committed));
    };
    let mut s = Groups::new(2);
    put(&mut s, 1, 1, Some(1));
    let mut t = Session::new(2, 2);
    assert_eq!(t.read(&mut s, 0, 9), Ok(Some(None)));
    put(&mut s, 3, 1, None);
    let freed = t.try_key(&mut s, 0, 1);
    assert_eq!(freed, Err(TxnError::SerializationFailure));

    for taken in [true, false] {
        let (n, k) = if taken { (20, 2) } else { (10, 4) };
        let mut t = Session::new(n, 2);
        assert_eq!(t.try_key(&mut s, 0, k), Ok(Some(true)));
        put(&mut s, n + 1, if taken { k } else { 3 }, Some(1));
        assert_eq!(t.write(&mut s, 1, 1, Some(1)), Ok(Some(())));
        s.until(|s| t.commit(s) && t.end(s).is_some());
        let whole = Some(End::Committed);
        assert_eq!(t.end(&s), if taken { REFUSED } else { whole });
    }

    // One that writes past its snapshot is told nothing.
    let mut t = Session::new(30, 2);
    assert_eq!(t.read(&mut s, 0, 9), Ok(Some(None)));
    let id = t.parts[0].unwrap().id;
    let e = s.rep(0).engine().unwrap();
    let before = e.savepoint(id).unwrap();
    e.write_derived(id, &key(6), Some(&[1])).unwrap();
    let again = e.insert_unique(id, &key(6), &[0], None);
    assert_eq!(again, Ok(Step::Done(Memory::Has(Insert::Exists))));
    e.rollback_to(id, before).unwrap();
    put(&mut s, 31, 6, Some(1));
    assert_eq!(t.write(&mut s, 1, 1, Some(1)), Ok(Some(())));
    s.until(|s| t.commit(s) && t.end(s).is_some());
    assert_eq!(t.end(&s), Some(End::Committed));
}

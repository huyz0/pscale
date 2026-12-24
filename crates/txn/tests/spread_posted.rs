//! Writes that a session does not wait for, and the question to prepare that may overtake them.

mod groups;
mod three;

use groups::*;
use pscale_txn::{Branch, Say, TxnError};

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

/// Two parts of one transaction; the second is to have as many writes as `n` says.
fn asked(s: &mut Groups, n: u64) -> [Branch; 2] {
    s.kept = vec![name(1)];
    let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
    let others = vec![(parts[1], n)];
    assert_eq!(s.commit_after(0, parts[0], others), Ok(true));
    parts
}

fn answers(s: &Groups) -> Vec<Say> {
    let yes_or_no = |m: &Say| matches!(m, Say::Yes(_) | Say::No(_));
    s.sent.iter().map(|m| m.say).filter(yes_or_no).collect()
}

#[test]
fn a_part_prepares_once_all_its_writes_are_there() {
    let mut s = Groups::new(2);
    let parts = asked(&mut s, 2);
    // Long enough for the question to be asked again.
    s.steps(70);
    let prepares = |s: &Groups| s.sent.iter().filter(|m| m.say == Say::Prepare(2)).count();
    assert!(prepares(&s) >= 2);
    s.arrived(parts[1], 1, None);
    s.steps(20);
    assert_eq!(answers(&s), []);
    let before = prepares(&s);
    s.arrived(parts[1], 2, None);
    // The last one answers what was asked: nobody asks again.
    s.until(|s| s.end(parts[0]).is_some());
    assert_eq!(s.end(parts[0]), Some(End::Committed));
    assert!(matches!(answers(&s)[..], [Say::Yes(_)]));
    assert!(prepares(&s) <= before + 1);
    s.until(|s| s.newest_led(1, 1).is_some());
    s.step();
    assert_eq!(s.newest(1, 1), s.newest_led(1, 1));
}

#[test]
fn a_part_whose_writes_came_first_prepares_at_once() {
    let mut s = Groups::new(2);
    s.kept = vec![name(1)];
    let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
    s.arrived(parts[1], 1, None);
    assert_eq!(s.commit_after(0, parts[0], vec![(parts[1], 1)]), Ok(true));
    s.until(|s| s.end(parts[0]).is_some());
    assert_eq!(s.end(parts[0]), Some(End::Committed));
    assert_eq!(
        s.sent.iter().filter(|m| m.say == Say::Prepare(1)).count(),
        1
    );
}

/// Whether the question or the failed write comes first.
#[test]
fn a_write_that_failed_ends_the_transaction_and_says_why() {
    for early in [false, true] {
        let mut s = Groups::new(2);
        let why = Some(TxnError::WriteSetTooLarge);
        let parts = if early {
            s.kept = vec![name(1)];
            let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
            s.arrived(parts[1], 1, why);
            s.arrived(parts[1], 2, why);
            assert_eq!(s.commit_after(0, parts[0], vec![(parts[1], 2)]), Ok(true));
            parts
        } else {
            let parts = asked(&mut s, 2);
            s.steps(5);
            // The rest need not come.
            s.arrived(parts[1], 1, why);
            parts
        };
        s.until(|s| s.end(parts[0]).is_some());
        assert_eq!(
            s.end(parts[0]),
            Some(End::Aborted(TxnError::WriteSetTooLarge))
        );
        assert_eq!(s.newest(1, 1), None);
    }
}

#[test]
fn a_write_that_failed_and_was_taken_back_ends_nothing() {
    let mut s = Groups::new(2);
    s.kept = vec![name(1)];
    let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
    s.arrived(parts[1], 1, Some(TxnError::WriteSetTooLarge));
    s.arrived(parts[1], 1, None);
    assert_eq!(s.commit_after(0, parts[0], vec![(parts[1], 1)]), Ok(true));
    s.until(|s| s.end(parts[0]).is_some());
    assert_eq!(s.end(parts[0]), Some(End::Committed));
}

/// The session's connection to the part broke with the write.
#[test]
fn a_part_that_ends_before_its_writes_came_says_no() {
    let mut s = Groups::new(2);
    let parts = asked(&mut s, 1);
    s.steps(5);
    s.rep(1).engine().unwrap().rollback(parts[1].id).unwrap();
    // Too late.
    s.arrived(parts[1], 1, None);
    s.until(|s| s.end(parts[0]).is_some());
    let why = TxnError::SerializationFailure;
    assert_eq!(s.end(parts[0]), Some(End::Aborted(why)));
}

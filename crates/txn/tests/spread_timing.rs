//! When what is not answered is asked or said again, and when it is given up.

mod groups;
mod three;

use groups::*;
use pscale_txn::{Branch, Message, Say};
use three::*;

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

/// Two parts, each with a write of key 1, `at` steps late, and the commit of both asked for.
fn asked(at: u64) -> (Groups, [Branch; 2]) {
    let mut s = Groups::new(2);
    s.kept = vec![name(1)];
    s.steps(at);
    let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
    assert_eq!(s.commit(0, &parts), Ok(true));
    (s, parts)
}

/// The steps from one message that `lost` names to the next, for 4 s in which none arrives, nor any
/// that `mute` names.
fn gaps(lost: fn(&Say) -> bool, mute: fn(&Message) -> bool) -> Vec<u64> {
    let (mut s, _) = asked(0);
    let mut at = vec![];
    for step in 0..400 {
        s.step_with(|_, m: Message| {
            if lost(&m.say) {
                at.push(step);
            }
            if lost(&m.say) || mute(&m) {
                vec![]
            } else {
                vec![0]
            }
        });
    }
    at.windows(2).map(|w| w[1] - w[0]).collect()
}

/// Every half second, at the look that finds it so.
#[test]
fn what_is_not_answered_goes_again_each_half_second() {
    let prepares = gaps(|s| *s == Say::Prepare(0), |_| false);
    // One in doubt that asks is told too.
    let asks = |m: &Message| m.say == Say::Inquire;
    let commits = gaps(|s| matches!(s, Say::Commit(_)), asks);
    let inquiries = gaps(
        |s| *s == Say::Inquire,
        |m| m.from.group == G && m.say != Say::Prepare(0),
    );
    for gaps in [prepares, commits, inquiries] {
        // The first is said between two looks.
        assert!((49..=60).contains(&gaps[0]), "{gaps:?}");
        assert_eq!(gaps[1..], vec![50; gaps.len() - 1]);
        assert!(gaps.len() >= 6, "{gaps:?}");
    }
}

/// What takes longer than `participant_timeout`, ten seconds, ends at the next look, which may be
/// one step later or ten; and one more until that is in the log.
#[test]
fn a_group_that_says_nothing_is_given_up_after_its_time() {
    let took = (0..10).map(|at| {
        let (mut s, parts) = asked(at);
        let from = s.steps;
        while s.end(parts[0]).is_none() {
            s.step_with(|_, m| {
                if m.say == Say::Prepare(0) {
                    vec![]
                } else {
                    vec![0]
                }
            });
            assert!(s.steps < from + 2_000, "given up");
        }
        assert!(matches!(s.end(parts[0]), Some(End::Aborted(_))));
        s.steps - from
    });
    let mut took: Vec<_> = took.collect();
    took.sort_unstable();
    assert_eq!(took, (1_002..=1_011).collect::<Vec<_>>());
}

/// The same of a part that nobody names any more.
#[test]
fn a_part_nobody_names_ends_after_its_time() {
    let took = (0..10).map(|at| {
        let mut s = Groups::new(1);
        s.steps(at);
        let part = s.write(0, name(1), 1, 7);
        let from = s.steps;
        while s.rep(0).takes_part(&part).is_ok() {
            s.step();
            assert!(s.steps < from + 2_000, "it ends");
        }
        s.steps - from
    });
    let mut took: Vec<_> = took.collect();
    took.sort_unstable();
    assert_eq!(took, (1_001..=1_010).collect::<Vec<_>>());
}

//! AC-10: deadlocks over groups where many wait, and how much work that is.

mod groups;
mod probes;
mod three;
mod txns;

use groups::*;
use probes::*;
use pscale_txn::{LockMode, Probe, Seek};
use three::*;
use txns::*;

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

/// Many wait for one row: what a round of all their searches takes is spread over many looks.
#[test]
fn a_hot_row_does_not_hold_up_its_leader() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    s.kept = (0..600).map(name).collect();
    for n in 0..600 {
        assert_eq!(txns.write(&mut s, n, 0, 1), n > 0);
    }
    for n in 1..600 {
        assert_eq!(txns.check(&mut s, n, 0), Ok(()));
    }
    assert_eq!(sent(&mut s).len(), 599);
    let mut most = 0;
    for _ in 0..1_500 {
        let before = s.asked;
        s.step();
        most = most.max(s.asked - before);
    }
    // A search goes through a queue of 600 at least once, and a look through 10,000.
    assert!((5..=17).contains(&most), "{most} at once");
    assert!(s.asked > 1_200, "two rounds of all: {}", s.asked);
}

/// A search asks about so many transactions and no more, and so do all of a leader's.
#[test]
fn searches_are_bounded() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    for n in 100..1_200 {
        let b = part(&mut s, txns.0.entry(n).or_default(), n, 0);
        let e = s.rep(0).engine().unwrap();
        let l = e.lock_object(b.id, &key(1), LockMode::Share);
        assert_eq!(l, Ok(Step::Done(())));
    }
    let mut asked = 0;
    for n in 0..80 {
        assert!(txns.write(&mut s, n, 0, 1));
        assert_eq!(txns.check(&mut s, n, 0), Ok(()));
        let now = sent(&mut s).len();
        assert!(n >= 65 || now == 1_000, "{n}: {now}");
        asked += now;
    }
    assert_eq!(asked, 65_536);
}

/// Many ask at once about one that waits in a long queue: the queue is not gone through for each.
#[test]
fn many_questions_do_not_hold_up_a_leader() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    s.kept = (0..1_300).map(name).collect();
    for n in 0..1_001 {
        assert_eq!(txns.write(&mut s, n, 0, 1), n > 0);
    }
    // The last of them holds what 200 others wait for.
    assert!(!txns.write(&mut s, 1_000, 1, 1));
    for n in 1_001..1_201 {
        assert!(txns.write(&mut s, n, 1, 1));
        assert_eq!(txns.check(&mut s, n, 1), Ok(()));
    }
    let answers = |sent: Vec<Probe>| {
        let of = |p: &&Probe| matches!(p.seek, Seek::Waits(who, _) if who == name(1_000));
        sent.iter().filter(of).count()
    };
    let now: usize = sent(&mut s).iter().map(|p| answers(give(&mut s, p))).sum();
    // One by one an answer goes through the queue, and 10,000 are gone through until the next look.
    assert!((1..=10).contains(&now), "{now} at once");
    let mut all = now;
    // The next look is within a tenth of a second.
    for _ in 0..10 {
        s.step();
        all += answers(sent(&mut s));
    }
    assert_eq!(all, 200);
}

/// Two rows that many wait for, and whoever has one waits for the other: everyone asks about these
/// two, over and over, and one of them fails soon.
#[test]
fn many_questions_do_not_hold_up_an_answer() {
    for many in [1_000, 3_500] {
        two_busy_rows(many);
    }
}

fn two_busy_rows(many: u64) {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    s.kept = (0..2 + 2 * many).map(name).collect();
    assert!(!txns.write(&mut s, 0, 0, 1) && !txns.write(&mut s, 1, 1, 1));
    for n in 2..2 + 2 * many {
        assert!(txns.write(&mut s, n, n as usize % 2, 1));
    }
    assert!(txns.write(&mut s, 0, 1, 1) && txns.write(&mut s, 1, 0, 1));
    // They look last, when there are questions enough for a while.
    for n in (0..2 + 2 * many).rev() {
        assert_eq!(
            txns.check(&mut s, n, if n < 2 { 1 - n } else { n % 2 } as usize),
            Ok(())
        );
    }
    while s.victims.is_empty() {
        s.step();
        assert!(s.steps < 500, "{many}: no victim yet");
    }
    let (g, id) = s.victims[0];
    let lost = txns.of(g, id);
    assert!(lost < 2, "{many}: {lost}");
    txns.end(&mut s, lost);
    s.steps(200);
    assert_eq!(s.victims.len(), 1, "{many}: nobody else");
}

/// Questions about one behind thousands take all of a look, and still it goes on with its own.
#[test]
fn others_questions_do_not_keep_a_round_from_beginning() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    let (last, asks) = (3_500, 3_501);
    s.kept = (0..=asks).map(name).collect();
    for n in 0..=last {
        assert_eq!(txns.write(&mut s, n, 0, 1), n > 0);
    }
    assert!(!txns.write(&mut s, last, 1, 1) && txns.write(&mut s, asks, 1, 1));
    assert_eq!(txns.check(&mut s, asks, 1), Ok(()));
    let question = sent(&mut s).remove(0);
    assert_eq!(txns.check(&mut s, last, 0), Ok(()));
    drop(sent(&mut s));
    let mut rounds = 0;
    for _ in 0..100 {
        s.step();
        let own = sent(&mut s).into_iter();
        rounds += own.filter(|p| p.from.name == name(last)).count();
        give(&mut s, &question);
    }
    assert_eq!(rounds, 1, "half a second after its first");
}

/// All of a long chain promised, and each closes a cycle here: not all are looked at again at once.
#[test]
fn promises_that_end_together_do_not_hold_up_a_leader() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    // 1 waits for 2, that for 3, and so on; the last for what 1 and 0 share, and 0 for 1 elsewhere.
    let last = 300;
    s.kept = (0..=last).map(name).collect();
    let row = |n: u64| [0, 0, 0, 0, 0, 0, 1, (n / 256) as u8, n as u8];
    let lock = |s: &mut Groups, txns: &mut Txns, n: u64, k: u64, mode| {
        let b = part(s, txns.0.entry(n).or_default(), n, 0);
        let e = s.rep(0).engine().unwrap();
        matches!(e.lock_object(b.id, &row(k), mode), Ok(Step::Wait(_)))
    };
    for n in 0..2 {
        assert!(!lock(&mut s, &mut txns, n, 1, LockMode::Share));
    }
    for n in 2..=last {
        assert!(!lock(&mut s, &mut txns, n, n, LockMode::Update));
    }
    for n in 1..=last {
        assert!(lock(&mut s, &mut txns, n, n % last + 1, LockMode::Update));
    }
    assert!(!txns.write(&mut s, 1, 1, 1) && txns.write(&mut s, 0, 1, 1));
    assert_eq!(txns.check(&mut s, 0, 1), Ok(()));
    let now = sent(&mut s);
    assert_eq!(all_but_yes(&mut s, now).len(), 1);
    for n in 1..=last {
        assert_eq!(txns.check(&mut s, n, 0), Ok(()), "{n} promised");
    }
    let (mut most, mut all) = (0, 0);
    let mut heard = std::collections::BTreeSet::new();
    let from = s.steps;
    let mut took = 0;
    for _ in 0..1_500 {
        s.step();
        let now = sent(&mut s).into_iter().map(|p| p.from.name);
        let now: Vec<_> = now.filter(|n| *n != name(0)).collect();
        most = most.max(now.len());
        all += now.len();
        heard.extend(now);
        if heard.len() < 299 {
            took = s.steps - from;
        }
    }
    assert!(took <= 1_000, "{took} steps until all look again");
    assert_eq!(s.victims.len(), 1);
    // One fails, and each other goes on looking elsewhere: a question each.
    assert!(all >= 299 && most <= 60, "{most} at once of {all}");
}

/// Questions about one that waits for one other: as many are answered as are paid for, six for
/// each walk that answers one alone and two in a walk for all, and the rest at the next look.
#[test]
fn answers_are_counted_one_by_one() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    s.kept = (0..3).map(name).collect();
    // The asker waits for one that waits here for another.
    assert!(!txns.write(&mut s, 0, 0, 1) && !txns.write(&mut s, 1, 1, 1));
    assert!(txns.write(&mut s, 1, 0, 1) && txns.write(&mut s, 2, 1, 1));
    assert_eq!(txns.check(&mut s, 2, 1), Ok(()));
    let question = sent(&mut s).remove(0);
    s.steps(100);
    let answers = |sent: Vec<Probe>| {
        let of = |p: &&Probe| matches!(p.seek, Seek::Waits(who, _) if who == name(1));
        sent.iter().filter(of).count()
    };
    drop(sent(&mut s));
    let mut at_once = 0;
    for id in 0..12_000 {
        let mut p = question.clone();
        (p.from.name, p.from.part.id) = (name(10_000 + id), 10_000 + id);
        at_once += answers(give(&mut s, &p));
    }
    // From then on they wait, 10,000 at most: a walk for all of them comes to 5,000 a look.
    let mut looks = vec![];
    for _ in 0..40 {
        s.g.iter_mut().for_each(|t| t.tick(&ALL));
        s.deliver(0);
        looks.push(answers(sent(&mut s)));
    }
    let busy: Vec<_> = (0..40).filter(|i| looks[*i] > 0).collect();
    looks.retain(|n| *n > 0);
    assert_eq!((at_once, looks), (1_667, vec![5_000; 2]));
    assert_eq!(busy[1] - busy[0], 10, "a tenth of a second");
}

/// An answer names 10,000 waits at most, in whole ways.
#[test]
fn an_answer_names_so_many_waits() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    // Each waits for the next at a row of its own, and the last for 60 that share one.
    let (long, share) = (200, 60);
    for n in 0..long {
        assert!(!txns.write(&mut s, n, 0, n as u8 + 1));
    }
    for n in 0..share {
        let b = part(&mut s, txns.0.entry(1_000 + n).or_default(), 1_000 + n, 0);
        let e = s.rep(0).engine().unwrap();
        let l = e.lock_object(b.id, &key(250), LockMode::Share);
        assert_eq!(l, Ok(Step::Done(())));
    }
    for n in 0..long {
        let k = if n + 1 < long { n as u8 + 2 } else { 250 };
        assert!(txns.write(&mut s, n, 0, k));
    }
    assert!(!txns.write(&mut s, 0, 1, 1) && txns.write(&mut s, 2_000, 1, 1));
    assert_eq!(txns.check(&mut s, 2_000, 1), Ok(()));
    let question = sent(&mut s).remove(0);
    let said = give(&mut s, &question);
    let ways: Vec<usize> = said
        .iter()
        .filter_map(|p| match &p.seek {
            Seek::Waits(_, ways) => Some(ways.iter().map(|(_, w)| w.chain.waits.len())),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(ways, vec![200; 50]);
}

/// What was asked in one round is not taken for an answer in the next.
#[test]
fn each_round_has_a_number_of_its_own() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    s.kept = (0..2).map(name).collect();
    assert!(!txns.write(&mut s, 0, 0, 1) && txns.write(&mut s, 1, 0, 1));
    assert_eq!(txns.check(&mut s, 1, 0), Ok(()));
    let mut rounds = vec![];
    for _ in 0..400 {
        rounds.extend(sent(&mut s).iter().map(|p| p.from.round));
        s.g.iter_mut().for_each(|t| t.tick(&ALL));
        s.deliver(0);
    }
    assert!(rounds.len() >= 3, "{rounds:?}");
    assert!(rounds.is_sorted_by(|a, b| a < b), "{rounds:?}");
}

/// A leader whose own rounds take all of a look, every look, answers others all the same.
#[test]
fn own_rounds_do_not_keep_a_question_from_its_answer() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    let (many, asks) = (3_000, 5_000);
    s.kept = (0..=asks).map(name).collect();
    for n in 0..many {
        assert_eq!(txns.write(&mut s, n, 0, 1), n > 0);
    }
    for n in 1..many {
        assert_eq!(txns.check(&mut s, n, 0), Ok(()));
    }
    assert!(!txns.write(&mut s, 1, 1, 1) && txns.write(&mut s, asks, 1, 1));
    assert_eq!(txns.check(&mut s, asks, 1), Ok(()));
    let question = sent(&mut s).into_iter().find(|p| p.from.name == name(asks));
    let question = question.expect("it asks");
    s.steps(60);
    for look in 0..10 {
        // What is left of this look's work goes to questions; the next waits for another look.
        let mut left = 0;
        while !give(&mut s, &question).is_empty() {
            left += 1;
            assert!(left < 10_000);
        }
        let answered = |sent: Vec<Probe>| {
            let mut of = sent.iter();
            of.any(|p| matches!(p.seek, Seek::Waits(who, _) if who == name(1)))
        };
        let mut steps = 0;
        while !answered(sent(&mut s)) {
            s.step_with(|_, _| vec![]);
            steps += 1;
            assert!(steps <= 11, "{look}: {steps} steps");
        }
    }
}

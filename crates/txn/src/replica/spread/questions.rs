//! Questions of other groups' searches that this leader has not answered yet.

use std::collections::{BTreeMap, VecDeque};

use super::super::message::Seeker;
use crate::{Branch, TxnName};

/// How many wait; more are not answered, and asked again.
const MAX_WAITING: usize = 10_000;

/// Who asks about whom. A seeker's next round takes the place of its last, whose answer it would not
/// want any more.
#[derive(Debug, Default)]
pub(super) struct Questions {
    /// Whom any is about, the one asked about first before the rest.
    order: VecDeque<TxnName>,
    /// Who asks about each, in the order they came.
    from: BTreeMap<(TxnName, u64), Seeker>,
    /// Their places in that.
    places: BTreeMap<(TxnName, Branch), u64>,
    came: u64,
}

impl Questions {
    pub(super) fn push(&mut self, who: TxnName, from: Seeker) {
        if let Some(place) = self.places.get(&(who, from.part)) {
            let asked = self.from.get_mut(&(who, *place)).expect("it has a place");
            // One that was held up on its way does not put a later one out.
            asked.round = asked.round.max(from.round);
        } else if self.from.len() < MAX_WAITING {
            if self.next_about(who).is_none() {
                self.order.push_back(who);
            }
            self.came += 1;
            self.places.insert((who, from.part), self.came);
            self.from.insert((who, self.came), from);
        }
    }

    fn next_about(&self, who: TxnName) -> Option<u64> {
        let mut about = self.from.range((who, 0)..=(who, u64::MAX));
        Some(about.next()?.0.1)
    }

    /// Whom to answer about now; the next call names another, if any is asked about.
    pub(super) fn whom(&mut self) -> Option<TxnName> {
        let who = self.order.pop_front()?;
        self.order.push_back(who);
        Some(who)
    }

    /// Takes the next of those that ask about `who`.
    pub(super) fn take(&mut self, who: TxnName) -> Option<Seeker> {
        let place = self.next_about(who)?;
        let from = self.from.remove(&(who, place))?;
        self.places.remove(&(who, from.part));
        if self.next_about(who).is_none() {
            // The last that `whom` named is the last here.
            let at = self.order.iter().rposition(|w| *w == who);
            at.map(|at| self.order.remove(at));
        }
        Some(from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(number: u64) -> TxnName {
        TxnName {
            node: 1,
            start: 1,
            number,
        }
    }

    fn seeker(id: u64, round: u64) -> Seeker {
        let part = Branch {
            group: 1,
            term: 1,
            id,
        };
        let name = name(id);
        Seeker { name, part, round }
    }

    /// All that is asked, as it would be answered.
    fn all(q: &mut Questions) -> Vec<(TxnName, Seeker)> {
        let mut all = vec![];
        while let Some(who) = q.whom() {
            all.extend(std::iter::from_fn(|| q.take(who)).map(|from| (who, from)));
        }
        all
    }

    #[test]
    fn a_later_round_takes_the_place_of_the_last() {
        let mut q = Questions::default();
        for (who, id, round) in [(1, 7, 1), (1, 5, 2), (2, 7, 1), (1, 7, 3), (1, 7, 2)] {
            q.push(name(who), seeker(id, round));
        }
        let want = [(1, 7, 3), (1, 5, 2), (2, 7, 1)];
        assert_eq!(all(&mut q), want.map(|(w, id, r)| (name(w), seeker(id, r))));
    }

    #[test]
    fn each_that_is_asked_about_has_its_turn() {
        let mut q = Questions::default();
        for id in 0..3 {
            q.push(name(1), seeker(id, 1));
            q.push(name(2), seeker(id, 1));
        }
        let turns = std::iter::from_fn(|| {
            let who = q.whom()?;
            Some((who.number, q.take(who)?.part.id))
        });
        let want = [(1, 0), (2, 0), (1, 1), (2, 1), (1, 2), (2, 2)];
        assert_eq!(turns.collect::<Vec<_>>(), want);
        assert_eq!(q.take(name(1)), None);
    }

    #[test]
    fn so_many_wait_and_no_more() {
        let mut q = Questions::default();
        for id in 0..10_100 {
            q.push(name(1), seeker(id, 1));
        }
        q.push(name(1), seeker(5, 2));
        let had = all(&mut q);
        assert_eq!((had.len(), had[5].1.round), (10_000, 2));
        q.push(name(1), seeker(0, 3));
        assert_eq!(all(&mut q).len(), 1);
    }
}

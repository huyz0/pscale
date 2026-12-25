//! Whether a vector has what a query asks for: `@@`.

use crate::parser::Watch;
use crate::query::{Item, Operator, Query, Word};
use crate::stack::Stack;
use crate::steps::Steps;
use crate::vector::{Place, Stored, Vector};
use std::borrow::Cow;

mod row;
use row::row;

/// An answer where places may not be known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Answer {
    /// It has not.
    No,
    /// Only the places could tell.
    Maybe,
    /// It has.
    Yes,
}

/// Something that words are looked for in.
pub(crate) trait Terms<'a> {
    /// Whether it has the word.
    fn has<W: Watch>(
        &self,
        n: usize,
        word: Word<'_>,
        steps: &mut Steps<W>,
    ) -> Result<Answer, W::Stop>;

    /// Puts where it has the word into `hit`, whose places are empty.
    fn hit<W: Watch>(
        &self,
        n: usize,
        word: Word<'_>,
        hit: &mut Hit<'a>,
        steps: &mut Steps<W>,
    ) -> Result<Answer, W::Stop>;
}

/// Where a part of a query was found. For `Yes`, there are places or `not` is
/// set.
#[derive(Clone, Debug, Default)]
pub(crate) struct Hit<'a> {
    /// Where, in order: the last word's place if there are more.
    pub places: Cow<'a, [Stored]>,
    /// Whether it is everywhere but there.
    pub not: bool,
    /// How many places further back the first word is.
    pub width: i32,
}

/// Whether the vector has what the query asks for. A `hold` of the watch is for
/// the places of phrases in phrases.
pub fn finds<W: Watch>(vector: Vector<'_>, query: Query<'_>, watch: W) -> Result<bool, W::Stop> {
    // Phrases without places are not found, so this is never `Maybe`.
    Ok(!query.is_empty() && execute(query, &vector, &mut Steps::new(watch))? != Answer::No)
}

/// Whether a query finds what has these terms. A phrase whose places are not known is `No`.
pub(crate) fn execute<'a, W: Watch>(
    query: Query<'_>,
    terms: &impl Terms<'a>,
    steps: &mut Steps<W>,
) -> Result<Answer, W::Stop> {
    enum Open {
        Not,
        /// The left side comes; the operator is this item.
        Left(Operator, usize),
        /// The left side is known.
        Right(Operator, Answer),
    }
    let mut open: Stack<Open> = Stack::default();
    let mut at = 0;
    loop {
        steps.take(1)?;
        let mut answer = match query.item(at) {
            Item::Word(word) => terms.has(at, word, steps)?,
            Item::Operator {
                operator: Operator::Not,
                ..
            } => {
                open.push(Open::Not);
                at += 1;
                continue;
            }
            Item::Operator {
                operator: Operator::Phrase,
                ..
            } => match row(query, at, terms, steps)? {
                Some(true) => Answer::Yes,
                Some(false) => Answer::No,
                None => match phrase(query, at, terms, false, &mut Hit::default(), steps)? {
                    Answer::Maybe => Answer::No,
                    answer => answer,
                },
            },
            Item::Operator { operator, left, .. } => {
                open.push(Open::Left(operator, at));
                at += left;
                continue;
            }
        };
        loop {
            match open.pop() {
                None => return Ok(answer),
                Some(Open::Not) => {
                    answer = match answer {
                        Answer::No => Answer::Yes,
                        Answer::Maybe => Answer::Maybe,
                        Answer::Yes => Answer::No,
                    };
                }
                // One side is enough to tell.
                Some(Open::Left(Operator::And, _)) if answer == Answer::No => {}
                Some(Open::Left(Operator::Or, _)) if answer == Answer::Yes => {}
                Some(Open::Left(operator, of)) => {
                    open.push(Open::Right(operator, answer));
                    at = of + 1;
                    break;
                }
                Some(Open::Right(operator, left)) => {
                    answer = match operator {
                        Operator::And => left.min(answer),
                        _ => left.max(answer),
                    };
                }
            }
        }
    }
}

/// Whether the phrase that is item `start` of a query is there, and if `all`, where: `hit`.
pub(crate) fn phrase<'a, W: Watch>(
    query: Query<'_>,
    start: usize,
    terms: &impl Terms<'a>,
    all: bool,
    hit: &mut Hit<'a>,
    steps: &mut Steps<W>,
) -> Result<Answer, W::Stop> {
    enum Open<'a> {
        Not,
        Left(Operator, i16, usize),
        Right(Operator, i16, Answer, Hit<'a>),
    }
    let mut open: Stack<Open<'a>> = Stack::default();
    let mut at = start;
    loop {
        steps.take(1)?;
        *hit = Hit::default();
        let mut answer = match query.item(at) {
            Item::Word(word) => terms.hit(at, word, hit, steps)?,
            Item::Operator {
                operator: Operator::Not,
                ..
            } => {
                open.push(Open::Not);
                at += 1;
                continue;
            }
            Item::Operator {
                operator,
                distance,
                left,
            } => {
                open.push(Open::Left(operator, distance, at));
                at += left;
                continue;
            }
        };
        loop {
            match open.pop() {
                None => return Ok(answer),
                Some(Open::Not) => match answer {
                    Answer::No => {
                        (answer, hit.not) = (Answer::Yes, true);
                        hit.places = Cow::default();
                    }
                    Answer::Maybe => {}
                    Answer::Yes if hit.places.is_empty() => {
                        (answer, hit.not) = (Answer::No, false);
                    }
                    Answer::Yes => hit.not = !hit.not,
                },
                Some(Open::Left(operator, ..))
                    if operator != Operator::Or && answer == Answer::No =>
                {
                    *hit = Hit::default();
                }
                Some(Open::Left(operator, distance, of)) => {
                    steps.hold(own(hit))?;
                    open.push(Open::Right(operator, distance, answer, std::mem::take(hit)));
                    at = of + 1;
                    break;
                }
                Some(Open::Right(operator, distance, left, mut before)) => {
                    // What comes of both sides, and the right one, beside the
                    // left one that is held.
                    let places = before.places.len() + hit.places.len();
                    let more = own(hit) + places * size_of::<Stored>();
                    steps.hold(more)?;
                    steps.give(own(&before) + more);
                    steps.take(places)?;
                    let or = operator == Operator::Or;
                    let none = if or {
                        left == Answer::No && answer == Answer::No
                    } else {
                        answer == Answer::No
                    };
                    if none {
                        answer = Answer::No;
                        *hit = Hit::default();
                    } else if left == Answer::Maybe || answer == Answer::Maybe {
                        answer = Answer::Maybe;
                    } else {
                        // The width of what was not found counts for nothing.
                        if left == Answer::No {
                            before.width = 0;
                        }
                        if answer == Answer::No {
                            hit.width = 0;
                        }
                        let first = open.is_empty() && !all;
                        answer = join(operator, i32::from(distance), &before, hit, first);
                    }
                }
            }
        }
    }
}

/// The bytes that a hit holds itself.
fn own(hit: &Hit<'_>) -> usize {
    match &hit.places {
        Cow::Borrowed(_) => 0,
        Cow::Owned(places) => places.capacity() * size_of::<Stored>(),
    }
}

/// Which places of two lists count.
#[derive(Clone, Copy)]
pub(crate) struct Take {
    left: bool,
    right: bool,
    both: bool,
}

pub(crate) const ALL: Take = Take {
    left: true,
    right: true,
    both: true,
};
const LEFT: Take = Take {
    left: true,
    right: false,
    both: false,
};
const RIGHT: Take = Take {
    left: false,
    right: true,
    both: false,
};
const BOTH: Take = Take {
    left: false,
    right: false,
    both: true,
};

/// Thousands of phrases in each other could be wider than any number.
const WIDEST: i32 = 1 << 29;

/// Puts where both sides of an operator are, or either, into `right`.
fn join(
    operator: Operator,
    distance: i32,
    left: &Hit<'_>,
    right: &mut Hit<'_>,
    first: bool,
) -> Answer {
    // The places to compare are those of the last words, so the narrower side
    // moves to the end of the wider.
    let (width, by) = if operator == Operator::Phrase {
        let right = distance + right.width;
        ((left.width + right).min(WIDEST), [right, 0])
    } else {
        let width = left.width.max(right.width);
        (width, [width - left.width, width - right.width])
    };
    let (take, not) = match (operator, left.not, right.not) {
        (Operator::Or, true, true) => (BOTH, true),
        (Operator::Or, true, false) => (LEFT, true),
        (Operator::Or, false, true) => (RIGHT, true),
        (Operator::Or, false, false) | (_, true, true) => (ALL, operator != Operator::Or),
        (_, true, false) => (RIGHT, false),
        (_, false, true) => (LEFT, false),
        (_, false, false) => (BOTH, false),
    };
    let sides = [&*left.places, &*right.places];
    let mut some = false;
    let mut places = vec![];
    if first && !not {
        merge(sides, take, by, |_| {
            some = true;
            false
        });
    } else {
        let most = if take.left || take.right {
            sides[0].len() + sides[1].len()
        } else {
            sides[0].len().min(sides[1].len())
        };
        places = Vec::with_capacity(most);
        merge(sides, take, by, |place| {
            // As in Postgres, what does not fit wraps.
            places.push(Place::wrapped(place).stored());
            true
        });
        some = !places.is_empty();
    }
    *right = Hit {
        places: Cow::Owned(places),
        not,
        width,
    };
    if some || not { Answer::Yes } else { Answer::No }
}

/// Goes over the places of two lists, each moved, that `take` says, until
/// `next` answers false.
#[inline]
pub(crate) fn merge(
    sides: [&[Stored]; 2],
    take: Take,
    by: [i32; 2],
    mut next: impl FnMut(i32) -> bool,
) {
    let [left, right] = sides;
    let (mut a, mut b) = (0, 0);
    if !take.left && !take.right {
        // As below, for most phrases.
        let at = |place: Stored, by: i32| i32::from(Place::load(place).at()) + by;
        while let (Some(l), Some(r)) = (left.get(a), right.get(b)) {
            let (l, r) = (at(*l, by[0]), at(*r, by[1]));
            a += usize::from(l <= r);
            b += usize::from(r <= l);
            if l == r && l > 0 && !next(l) {
                return;
            }
        }
        return;
    }
    let here = |list: &[Stored], n: usize, by: i32| {
        list.get(n)
            .map(|place| i32::from(Place::load(*place).at()) + by)
    };
    loop {
        let (place, taken) = match (here(left, a, by[0]), here(right, b, by[1])) {
            (None, None) => return,
            (None, Some(_)) if !take.right => return,
            (Some(_), None) if !take.left => return,
            (Some(l), r) if r.is_none_or(|r| l < r) => {
                a += 1;
                (l, take.left)
            }
            (Some(l), Some(r)) if l == r => {
                (a, b) = (a + 1, b + 1);
                (r, take.both)
            }
            (_, Some(r)) => {
                b += 1;
                (r, take.right)
            }
            (Some(_), None) => return,
        };
        if taken && place > 0 && !next(place) {
            return;
        }
    }
}

impl<'v> Vector<'v> {
    /// The numbers of the lexemes that a word stands for, found one by one.
    pub(crate) fn matching(self, word: Word<'v>) -> impl Iterator<Item = usize> + 'v {
        let (start, end) = match self.find(word.lexeme) {
            Ok(n) if !word.prefix => (n, n + 1),
            Err(_) if !word.prefix => (0, 0),
            Ok(n) | Err(n) => (n, self.len()),
        };
        // The first of an exact word is it.
        (start..end).take_while(move |n| !word.prefix || self.lexeme(*n).starts_with(word.lexeme))
    }
}

impl<'a> Terms<'a> for Vector<'a> {
    fn has<W: Watch>(
        &self,
        _: usize,
        word: Word<'_>,
        steps: &mut Steps<W>,
    ) -> Result<Answer, W::Stop> {
        if !word.prefix && word.weights == 0 {
            let found = self.find(word.lexeme).is_ok();
            return Ok(if found { Answer::Yes } else { Answer::No });
        }
        for n in self.matching(word) {
            let places = self.places(n);
            steps.take(1 + places.len())?;
            // Without places, weights do not count.
            if word.weights == 0
                || places.is_empty()
                || places.iter().any(|place| word.takes(place.weight()))
            {
                return Ok(Answer::Yes);
            }
        }
        Ok(Answer::No)
    }

    fn hit<W: Watch>(
        &self,
        _: usize,
        word: Word<'_>,
        hit: &mut Hit<'a>,
        steps: &mut Steps<W>,
    ) -> Result<Answer, W::Stop> {
        if !word.prefix && word.weights == 0 {
            // Most are such.
            let Ok(n) = self.find(word.lexeme) else {
                return Ok(Answer::No);
            };
            hit.places = Cow::Borrowed(self.places(n).0);
            return Ok(if hit.places.is_empty() {
                Answer::Maybe
            } else {
                Answer::Yes
            });
        }
        let mut matching = self.matching(word);
        let Some(first) = matching.next() else {
            return Ok(Answer::No);
        };
        let mut all: Vec<Place> = vec![];
        for n in std::iter::once(first).chain(matching) {
            let places = self.places(n);
            if places.is_empty() {
                steps.give(all.capacity() * size_of::<Place>());
                return Ok(Answer::Maybe);
            }
            steps.take(1 + places.len())?;
            steps.grow(&mut all, places.len())?;
            all.extend(places.iter().filter(|place| word.takes(place.weight())));
        }
        steps.give(all.capacity() * size_of::<Place>());
        all.sort_unstable_by_key(|place| place.at());
        all.dedup_by_key(|place| place.at());
        // Often much fewer than there was room for.
        hit.places = all.iter().map(|place| place.stored()).collect();
        Ok(if hit.places.is_empty() {
            Answer::No
        } else {
            Answer::Yes
        })
    }
}

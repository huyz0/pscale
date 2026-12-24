//! Whether a vector has what a query asks for: `@@`.

use crate::query::{Item, Operator, Query, Word};
use crate::stack::Stack;
use crate::vector::{Place, Stored, Vector};
use std::borrow::Cow;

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
    fn has(&self, n: usize, word: Word<'_>) -> Answer;

    /// Puts where it has the word into `hit`, whose places are empty.
    fn hit(&self, n: usize, word: Word<'_>, hit: &mut Hit<'a>) -> Answer;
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

/// Whether the vector has what the query asks for.
pub fn finds(vector: Vector<'_>, query: Query<'_>) -> bool {
    // Phrases without places are not found, so this is never `Maybe`.
    !query.is_empty() && execute(query, &vector, false) != Answer::No
}

/// Whether a query finds what has these terms. `unsure`: a phrase whose places
/// are not known is `Maybe`, not `No`.
pub(crate) fn execute<'a>(query: Query<'_>, terms: &impl Terms<'a>, unsure: bool) -> Answer {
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
        let mut answer = match query.item(at) {
            Item::Word(word) => terms.has(at, word),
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
            } => match phrase(query, at, terms, &mut Hit::default(), true) {
                Answer::Maybe if !unsure => Answer::No,
                answer => answer,
            },
            Item::Operator { operator, left, .. } => {
                open.push(Open::Left(operator, at));
                at += left;
                continue;
            }
        };
        loop {
            match open.pop() {
                None => return answer,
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

/// Where the part of a query from item `start` on is. If `only` is set, a
/// phrase's places are not needed, only whether there are any.
pub(crate) fn phrase<'a>(
    query: Query<'_>,
    start: usize,
    terms: &impl Terms<'a>,
    hit: &mut Hit<'a>,
    only: bool,
) -> Answer {
    enum Open<'a> {
        Not,
        Left(Operator, i16, usize),
        Right(Operator, i16, Answer, Hit<'a>),
    }
    let mut open: Stack<Open<'a>> = Stack::default();
    let mut at = start;
    loop {
        *hit = Hit::default();
        let mut answer = match query.item(at) {
            Item::Word(word) => terms.hit(at, word, hit),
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
                None => return answer,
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
                    open.push(Open::Right(operator, distance, answer, std::mem::take(hit)));
                    at = of + 1;
                    break;
                }
                Some(Open::Right(operator, distance, left, mut before)) => {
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
                        let first = only && open.is_empty();
                        answer = join(operator, i32::from(distance), &before, hit, first);
                    }
                }
            }
        }
    }
}

/// Which places of two lists count.
#[derive(Clone, Copy)]
struct Take {
    left: bool,
    right: bool,
    both: bool,
}

const ALL: Take = Take {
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
        (
            distance + left.width + right.width,
            [distance + right.width, 0],
        )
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
fn merge(sides: [&[Stored]; 2], take: Take, by: [i32; 2], mut next: impl FnMut(i32) -> bool) {
    let [left, right] = sides;
    let (mut a, mut b) = (0, 0);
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

impl Vector<'_> {
    /// The numbers of the lexemes that a word stands for.
    pub(crate) fn matching(self, word: Word<'_>) -> std::ops::Range<usize> {
        let found = self.find(word.lexeme);
        if !word.prefix {
            return match found {
                Ok(n) => n..n + 1,
                Err(_) => 0..0,
            };
        }
        let start = found.unwrap_or_else(|n| n);
        let mut end = start;
        while end < self.len() && self.lexeme(end).starts_with(word.lexeme) {
            end += 1;
        }
        start..end
    }
}

impl<'a> Terms<'a> for Vector<'a> {
    fn has(&self, _: usize, word: Word<'_>) -> Answer {
        let some = self.matching(word).any(|n| {
            word.weights == 0 || {
                let places = self.places(n);
                // Without places, weights do not count.
                places.is_empty() || places.iter().any(|place| word.takes(place.weight()))
            }
        });
        if some { Answer::Yes } else { Answer::No }
    }

    fn hit(&self, _: usize, word: Word<'_>, hit: &mut Hit<'a>) -> Answer {
        let mut matching = self.matching(word);
        if matching.len() == 1 && word.weights == 0 {
            hit.places = Cow::Borrowed(self.places(matching.start).0);
            return if hit.places.is_empty() {
                Answer::Maybe
            } else {
                Answer::Yes
            };
        }
        let mut all = vec![];
        let known = matching.all(|n| {
            let places = self.places(n);
            all.extend(places.iter().filter(|place| word.takes(place.weight())));
            !places.is_empty()
        });
        if !known {
            return Answer::Maybe;
        }
        all.sort_unstable_by_key(|place: &Place| place.at());
        all.dedup_by_key(|place| place.at());
        hit.places = all.into_iter().map(Place::stored).collect();
        if hit.places.is_empty() {
            Answer::No
        } else {
            Answer::Yes
        }
    }
}

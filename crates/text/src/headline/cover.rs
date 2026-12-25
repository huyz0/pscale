//! The shortest pieces of a text that a query finds.

use super::{Found, Word};
use crate::parser::Watch;
use crate::query::{Item, Operator, Query};
use crate::search::{ALL, Answer, Hit, Terms, execute, merge, phrase};
use crate::stack::Stack;
use crate::steps::Steps;
use crate::vector::{Place, Stored};
use std::borrow::Cow;

/// Gives one after the other.
pub(super) struct Covers<'a> {
    words: &'a [Word],
    found: &'a Found,
    query: Query<'a>,
    /// Places to look at: a piece needs one of each. The parts of a query that
    /// are under `!` are not among them.
    hits: Vec<Hit<'a>>,
    /// The first place where the next one may start.
    from: i32,
}

fn at(place: &Stored) -> i32 {
    i32::from(Place::load(*place).at())
}

impl<'a> Covers<'a> {
    pub fn new<W: Watch>(
        words: &'a [Word],
        found: &'a Found,
        query: Query<'a>,
        steps: &mut Steps<W>,
    ) -> Result<Self, W::Stop> {
        Ok(Self {
            words,
            found,
            query,
            hits: hits(query, &Between::all(found), steps)?.unwrap_or_default(),
            from: 0,
        })
    }

    /// The first and the last word of the next one: `hlCover`.
    pub fn next<W: Watch>(
        &mut self,
        steps: &mut Steps<W>,
    ) -> Result<Option<(usize, usize)>, W::Stop> {
        loop {
            steps.take(1 + self.hits.len())?;
            // Up to where each was there once, and from there back.
            let mut to = -1;
            for hit in &self.hits {
                let n = hit.places.partition_point(|place| at(place) < self.from);
                let Some(first) = hit.places.get(n) else {
                    return Ok(None);
                };
                to = to.max(at(first));
            }
            if to < 0 {
                return Ok(None);
            }
            let starts = self.hits.iter().map(|hit| {
                let n = hit
                    .places
                    .partition_point(|place| at(place) - hit.width <= to);
                n.checked_sub(1)
                    .map_or(-1, |n| at(&hit.places[n]) - hit.width)
            });
            let from = starts.min().unwrap_or(-1).max(self.from);
            self.from = from + 1;
            if from > to {
                continue;
            }
            let place = |n: &u32| i32::from(self.words[*n as usize].place);
            let all = &self.found.words;
            let first = all.partition_point(|n| place(n) < from);
            let last = all.partition_point(|n| place(n) <= to);
            let between = Between {
                found: self.found,
                from,
                to,
            };
            // A part under `!` may be there.
            if first < last && execute(self.query, &between, steps)? == Answer::Yes {
                return Ok(Some((all[first] as usize, all[last - 1] as usize)));
            }
        }
    }
}

/// The words of the query at some places.
struct Between<'a> {
    found: &'a Found,
    from: i32,
    to: i32,
}

impl<'a> Between<'a> {
    fn all(found: &'a Found) -> Self {
        Self {
            found,
            from: 0,
            to: i32::MAX,
        }
    }

    fn places(&self, n: usize) -> &'a [Stored] {
        let (start, end) = self.found.items[n];
        let places = &self.found.places[start as usize..end as usize];
        let first = places.partition_point(|place| at(place) < self.from);
        let last = places.partition_point(|place| at(place) <= self.to);
        &places[first..last]
    }
}

impl<'a> Terms<'a> for Between<'a> {
    fn has<W: Watch>(
        &self,
        n: usize,
        _: crate::query::Word<'_>,
        _: &mut Steps<W>,
    ) -> Result<Answer, W::Stop> {
        Ok(if self.places(n).is_empty() {
            Answer::No
        } else {
            Answer::Yes
        })
    }

    fn hit<W: Watch>(
        &self,
        n: usize,
        word: crate::query::Word<'_>,
        hit: &mut Hit<'a>,
        steps: &mut Steps<W>,
    ) -> Result<Answer, W::Stop> {
        hit.places = Cow::Borrowed(self.places(n));
        self.has(n, word, steps)
    }
}

/// Where the parts of a query are that all must be there, or `None` if it does
/// not find the text: `TS_execute_locations`.
fn hits<'a, W: Watch>(
    query: Query<'_>,
    terms: &impl Terms<'a>,
    steps: &mut Steps<W>,
) -> Result<Option<Vec<Hit<'a>>>, W::Stop> {
    enum Open<'a> {
        Not,
        Left(Operator, usize),
        Right(Operator, Option<Vec<Hit<'a>>>),
    }
    if query.is_empty() {
        return Ok(None);
    }
    // Each operator may wait for its right side, with a list for its left one.
    let most = size_of::<Open<'a>>() + size_of::<Hit<'a>>();
    steps.hold(query.len() * most)?;
    let mut open: Stack<Open<'a>> = Stack::default();
    let mut at = 0;
    loop {
        steps.take(1)?;
        let mut hit = Hit::default();
        let answer = match query.item(at) {
            Item::Word(word) => terms.hit(at, word, &mut hit, steps)?,
            Item::Operator {
                operator: Operator::Phrase,
                ..
            } => phrase(query, at, terms, true, &mut hit, steps)?,
            Item::Operator {
                operator: Operator::Not,
                ..
            } => {
                open.push(Open::Not);
                at += 1;
                continue;
            }
            Item::Operator { operator, left, .. } => {
                open.push(Open::Left(operator, at));
                at += left;
                continue;
            }
        };
        let mut some = match answer {
            Answer::Yes if hit.not => Some(vec![]),
            Answer::Yes => Some(vec![hit]),
            _ => None,
        };
        loop {
            match open.pop() {
                None => return Ok(some),
                Some(Open::Not) => {
                    some = match some {
                        None => Some(vec![]),
                        Some(_) => None,
                    };
                }
                Some(Open::Left(Operator::And, _)) if some.is_none() => {}
                Some(Open::Left(operator, of)) => {
                    open.push(Open::Right(operator, some));
                    at = of + 1;
                    break;
                }
                Some(Open::Right(Operator::And, left)) => {
                    some = some.zip(left).map(|(mut right, mut left)| {
                        // Their order does not matter, and the longer one stays where it is.
                        if left.len() < right.len() {
                            std::mem::swap(&mut left, &mut right);
                        }
                        left.append(&mut right);
                        left
                    });
                }
                Some(Open::Right(_, left)) => {
                    some = match (left, some) {
                        (Some(left), Some(right)) if left.is_empty() => Some(right),
                        (Some(left), Some(right)) if right.is_empty() => Some(left),
                        (Some(left), Some(right)) => Some(either(&left, &right, steps)?),
                        (left, right) => left.or(right),
                    };
                }
            }
        }
    }
}

/// `(a & b) | (c & d)` is `(a | c) & (a | d) & (b | c) & (b | d)`.
fn either<'a, W: Watch>(
    left: &[Hit<'_>],
    right: &[Hit<'_>],
    steps: &mut Steps<W>,
) -> Result<Vec<Hit<'a>>, W::Stop> {
    let mut all = vec![];
    steps.grow(&mut all, left.len().saturating_mul(right.len()))?;
    for (l, r) in left.iter().flat_map(|l| right.iter().map(move |r| (l, r))) {
        let most = l.places.len() + r.places.len();
        steps.take(1 + most)?;
        steps.hold(most * size_of::<Stored>())?;
        let mut places = Vec::with_capacity(most);
        merge([&l.places, &r.places], ALL, [0, 0], |place| {
            places.push(Place::wrapped(place).stored());
            true
        });
        all.push(Hit {
            places: Cow::Owned(places),
            not: false,
            width: l.width.max(r.width),
        });
    }
    Ok(all)
}

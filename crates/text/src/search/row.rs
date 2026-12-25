//! Phrases of a few words.

use super::{Answer, Hit, Terms, own};
use crate::parser::Watch;
use crate::query::{Item, Operator, Query, Word};
use crate::steps::Steps;
use crate::vector::Place;

/// So many words in a row [`row`] looks for at the most.
const ROW: usize = 4;

/// What [`super::phrase`] says for a few words one after the other, as most phrases are: it compares their places
/// at once and holds none between two words. None for any other phrase, and if places are not known.
pub(super) fn row<'a, W: Watch>(
    query: Query<'_>,
    start: usize,
    terms: &impl Terms<'a>,
    steps: &mut Steps<W>,
) -> Result<Option<bool>, W::Stop> {
    // The last word first, and how far before it each is.
    let none = Word {
        lexeme: &[],
        weights: 0,
        prefix: false,
    };
    let mut words = [(0, none, 0); ROW];
    let (mut at, mut far, mut n) = (start, 0, 0);
    loop {
        if n == ROW {
            return Ok(None);
        }
        match query.item(at) {
            Item::Word(word) => {
                words[n] = (at, word, far);
                n += 1;
                break;
            }
            Item::Operator {
                operator: Operator::Phrase,
                distance,
                left,
            } => {
                let Item::Word(word) = query.item(at + 1) else {
                    return Ok(None);
                };
                words[n] = (at + 1, word, far);
                n += 1;
                far += i32::from(distance);
                at += left;
            }
            Item::Operator { .. } => return Ok(None),
        }
    }
    let mut hits: [Hit<'a>; ROW] = Default::default();
    let mut held = 0;
    // The first word first, as a phrase is read.
    for ((at, word, _), hit) in words[..n].iter().zip(&mut hits).rev() {
        steps.take(1)?;
        let answer = terms.hit(*at, *word, hit, steps)?;
        match answer {
            Answer::No | Answer::Maybe => {
                steps.give(held);
                return Ok((answer == Answer::No).then_some(false));
            }
            Answer::Yes => held += own(hit),
        }
        steps.hold(own(hit))?;
        // Only a vector received in its binary form has such a place, and no phrase ends there.
        if hit
            .places
            .first()
            .is_some_and(|p| Place::load(*p).at() == 0)
        {
            steps.give(held);
            return Ok(None);
        }
    }
    let found = in_a_row((&words[..n], &hits[..n]), steps);
    steps.give(held);
    found
}

/// Whether the words have places as far apart as they are to be. The last word comes first.
fn in_a_row<W: Watch>(
    (words, hits): (&[(usize, Word<'_>, i32)], &[Hit<'_>]),
    steps: &mut Steps<W>,
) -> Result<Option<bool>, W::Stop> {
    steps.take(hits.iter().map(|h| h.places.len()).sum())?;
    let mut next = [0; ROW];
    let Some((last, before)) = hits.split_first() else {
        return Ok(None);
    };
    'last: for place in last.places.iter() {
        let place = i32::from(Place::load(*place).at());
        for ((hit, (_, _, far)), next) in before.iter().zip(&words[1..]).zip(&mut next) {
            let is = loop {
                let Some(at) = hit.places.get(*next) else {
                    return Ok(Some(false));
                };
                let at = i32::from(Place::load(*at).at()) + far;
                if at >= place {
                    break at == place;
                }
                *next += 1;
            };
            if !is {
                continue 'last;
            }
        }
        return Ok(Some(true));
    }
    Ok(Some(false))
}

#[cfg(test)]
mod tests;

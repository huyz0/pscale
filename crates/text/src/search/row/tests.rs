//! The direct way finds what the general one does.

use super::super::{Answer, Hit, phrase};
use super::row;
use crate::Message;
use crate::parser::Unwatched;
use crate::query::{self, Item, Operator, Query};
use crate::steps::Steps;
use crate::vector::{self, Vector};

/// A few different numbers below `below`, always the same.
struct Dice(u64);

impl Dice {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(11);
        (self.0 >> 33) % below
    }
}

/// The binary form of words at some places, a few without any and some with weights: only this form can say place 0.
fn vector(d: &mut Dice) -> Vec<u8> {
    let (mut words, mut count) = (Vec::new(), 0_u32);
    for word in ["a", "ab", "b", "c"] {
        let mut places: Vec<_> = (0..d.next(6)).map(|_| 1 + d.next(12) as u16).collect();
        if d.next(20) == 0 {
            places.push(0);
        }
        if d.next(9) == 0 {
            places.push(16_383);
        }
        if places.is_empty() && d.next(2) == 0 {
            continue;
        }
        places.sort_unstable();
        places.dedup();
        count += 1;
        words.extend(word.bytes().chain([0]));
        words.extend((places.len() as u16).to_be_bytes());
        // Half have the weight D, the others B or A.
        let weighed = |p: &u16| p | [0, 0, 2, 3][d.next(4) as usize] << 14;
        words.extend(places.iter().map(weighed).flat_map(u16::to_be_bytes));
    }
    [&count.to_be_bytes()[..], &words].concat()
}

fn wanted(d: &mut Dice) -> String {
    let mut text = String::new();
    for n in 0..2 + d.next(4) {
        if n > 0 {
            text += [" <-> ", " <-> ", " <2> ", " <0> ", " <16380> "][d.next(5) as usize];
        }
        text += [
            "a",
            "b",
            "c",
            "a:*",
            "b:A",
            "nope",
            "!a",
            "(a | b)",
            "(a <-> b)",
        ][(d.next(9) * (1 + d.next(3)) / 3) as usize];
    }
    text
}

#[test]
fn a_few_words_in_a_row_are_found_as_any_phrase_is() {
    let d = &mut Dice(7);
    let (mut found, mut not, mut others) = (0, 0, 0);
    for _ in 0..60_000 {
        let (text, of) = (wanted(d), vector(d));
        let (mut q, mut v) = (Vec::new(), Vec::new());
        query::read(&text, &mut q).unwrap();
        vector::receive(&mut Message::new(&of), &mut v).unwrap();
        let (q, v) = (Query::new(&q), Vector::new(&v));
        assert!(
            matches!(
                q.item(0),
                Item::Operator {
                    operator: Operator::Phrase,
                    ..
                }
            ),
            "{text}"
        );
        let Ok(got) = row(q, 0, &v, &mut Steps::new(Unwatched));
        let Ok(want) = phrase(
            q,
            0,
            &v,
            false,
            &mut Hit::default(),
            &mut Steps::new(Unwatched),
        );
        match got {
            None => others += 1,
            Some(true) => found += 1,
            Some(false) => not += 1,
        }
        if let Some(got) = got {
            assert_eq!(got, want == Answer::Yes, "{of:?} @@ {text}");
        }
        let at_0 = v
            .iter()
            .any(|(_, places)| places.iter().any(|p| p.at() == 0));
        let simple = !at_0 && !text.contains(['!', '(']) && text.matches('<').count() < 4;
        assert!(
            got.is_some() || !simple || want != Answer::Yes,
            "{of:?} @@ {text}"
        );
    }
    assert!(
        found > 2000 && not > 2000 && others > 2000,
        "{found} {not} {others}"
    );
}

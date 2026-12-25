//! Ranking texts by BM25: what is looked for, what it is worth among a table's texts, and what one
//! text gets for it. The arithmetic is Lucene's, step by step, so that an index's ranking and
//! the score of a text at hand agree to the last bit.

mod asked;
mod length;
mod stored;

pub use asked::{Asked, Phrase};
pub use length::{decode as length, encode as norm};

use crate::dictionary::{Configuration, Read, Room};
use crate::parser::Watch;

/// How soon more of a word adds little, and how much a text's length counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Weighing {
    /// `k1`.
    pub k1: f32,
    /// `b`.
    pub b: f32,
}

impl Default for Weighing {
    fn default() -> Self {
        Self { k1: 1.2, b: 0.75 }
    }
}

/// What the texts of a table have, those without a lexeme left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// How many there are.
    pub texts: i64,
    /// Their lexemes, each as often as it occurs.
    pub lexemes: i64,
    /// How many have each of [`Asked::words`].
    pub with: Vec<i64>,
}

impl Counts {
    /// None yet, for so many words.
    pub fn new(words: usize) -> Self {
        Self {
            with: vec![0; words],
            ..Self::default()
        }
    }

    /// Counts a text that [`Found::read`] has read.
    pub fn add(&mut self, text: &Found) {
        if text.lexemes == 0 {
            return;
        }
        self.texts += 1;
        self.lexemes += i64::from(text.lexemes);
        for (with, &times) in self.with.iter_mut().zip(&text.times) {
            *with += i64::from(times > 0);
        }
    }
}

/// Gives `each` the place and the lexeme of every word of a text that is searched for: the places
/// count from 0, and a stop word takes one too. A lexeme that is too long is left out.
pub fn lexemes<W: Watch>(
    configuration: Configuration,
    text: &str,
    room: &mut Room,
    watch: W,
    mut each: impl FnMut(&mut W, u32, &str) -> Result<(), W::Stop>,
) -> Result<(), W::Stop> {
    let mut reader = configuration.read(text, room, watch);
    let mut place = 0u32;
    loop {
        let (watch, read) = reader.next_with()?;
        match read {
            Some(Read::Lexeme(lexeme)) => each(watch, place, lexeme)?,
            Some(Read::Stop) => {}
            Some(Read::TooLong) => continue,
            None => return Ok(()),
        }
        place = place.saturating_add(1);
    }
}

/// How many places are looked for, some ten in a microsecond, before a question whether to go on.
const LOOKS: usize = 1 << 12;

/// Which of some words a text has. One that is used again allocates little.
#[derive(Debug, Default)]
pub struct Found {
    room: Room,
    /// How often it has each.
    times: Vec<u32>,
    /// Where: a place and a word, in order. Only if someone asks for phrases.
    places: Vec<(u32, u32)>,
    lexemes: u32,
}

impl Found {
    /// Reads a text.
    pub fn read<W: Watch>(
        &mut self,
        (configuration, asked): (Configuration, &Asked),
        text: &str,
        watch: W,
    ) -> Result<(), W::Stop> {
        let Self {
            room,
            times,
            places,
            lexemes: all,
        } = self;
        times.clear();
        times.resize(asked.words().len(), 0);
        places.clear();
        *all = 0;
        lexemes(configuration, text, room, watch, |watch, place, lexeme| {
            *all = all.saturating_add(1);
            let Some(word) = asked.find(lexeme.as_bytes()) else {
                return Ok(());
            };
            times[word] = times[word].saturating_add(1);
            if asked.has_phrases() {
                if places.len() == places.capacity() {
                    let more = places.len().max(64);
                    watch.hold(2 * more * size_of::<(u32, u32)>())?;
                    places.reserve_exact(more);
                }
                places.push((place, word as u32));
            }
            Ok(())
        })
    }

    /// The bytes it holds.
    pub fn size(&self) -> usize {
        4 * self.times.capacity() + size_of::<(u32, u32)>() * self.places.capacity()
    }

    /// How often it has all words of `phrase`, each at its distance from the first. `looks` counts what was
    /// looked at for all phrases.
    fn times<W: Watch>(
        &self,
        phrase: &Phrase,
        (looks, watch): (&mut usize, &mut W),
    ) -> Result<u32, W::Stop> {
        let [(first, _), rest @ ..] = phrase.words() else {
            return Ok(0);
        };
        if rest.is_empty() {
            return Ok(self.times[*first as usize]);
        }
        let mut look = |n: usize| {
            *looks += n;
            if *looks < LOOKS {
                return Ok(());
            }
            *looks = 0;
            watch.go_on()
        };
        look(phrase.words().len())?;
        if phrase.words().iter().any(|w| self.times[w.0 as usize] == 0) {
            return Ok(0);
        }
        let has = |place: Option<u32>, word| {
            place.is_some_and(|p| self.places.binary_search(&(p, word)).is_ok())
        };
        let mut times = 0;
        for places in self.places.chunks(LOOKS) {
            look(places.len())?;
            for (at, _) in places.iter().filter(|p| p.1 == *first) {
                let mut all = true;
                for (word, far) in rest {
                    look(1)?;
                    if !has(at.checked_add(*far), *word) {
                        all = false;
                        break;
                    }
                }
                times += u32::from(all);
            }
        }
        Ok(times)
    }
}

/// What a text gets for each thing that is asked for: BM25 by the counts of a table.
#[derive(Clone, Debug, PartialEq)]
pub struct Ranking {
    /// How texts are read.
    pub configuration: Configuration,
    /// How they are weighed.
    pub by: Weighing,
    /// What is looked for.
    pub asked: Asked,
    /// What the table's texts have of it.
    pub counts: Counts,
    /// What each phrase of `asked` is worth at the most.
    worth: Vec<f32>,
    /// By the byte that stands for a text's length, how much one occurrence counts.
    short: Box<[f32; 256]>,
}

impl Ranking {
    /// By `counts`, which has a number for each word of `asked`.
    pub fn new(configuration: Configuration, by: Weighing, asked: Asked, counts: Counts) -> Self {
        let rare = |word: usize| {
            let with = counts.with.get(word).copied().unwrap_or(0) as f64;
            let without = counts.texts as f64 - with;
            (1.0 + (without + 0.5) / (with + 0.5)).ln() as f32
        };
        let worth = asked.phrases().iter().map(|p| {
            let all = p.words().iter().map(|w| f64::from(rare(w.0 as usize)));
            p.times() as f32 * all.sum::<f64>() as f32
        });
        let worth = worth.collect();
        let average = match counts.texts {
            ..=0 => 1.0,
            texts => (counts.lexemes as f64 / texts as f64) as f32,
        };
        let Weighing { k1, b } = by;
        let short = |byte| 1.0 / (k1 * ((1.0 - b) + b * length(byte) as f32 / average));
        let short = Box::new(std::array::from_fn(|byte| short(byte as u8)));
        Self {
            configuration,
            by,
            asked,
            counts,
            worth,
            short,
        }
    }

    /// What `<@>` gives for a text that `found` has read: BM25 below zero, so that the best come
    /// first, and zero if it has nothing that is asked for.
    pub fn score<W: Watch>(&self, found: &Found, mut watch: W) -> Result<f64, W::Stop> {
        let short = self.short[usize::from(norm(found.lexemes))];
        let (mut sum, mut looks) = (0.0, 0);
        for (phrase, worth) in self.asked.phrases().iter().zip(&self.worth) {
            let times = found.times(phrase, (&mut looks, &mut watch))?;
            if times > 0 {
                sum += f64::from(worth - worth / (1.0 + times as f32 * short));
            }
        }
        if sum == 0.0 {
            return Ok(0.0);
        }
        Ok(-f64::from(sum as f32) * (f64::from(self.by.k1) + 1.0))
    }
}

#[cfg(test)]
mod tests;

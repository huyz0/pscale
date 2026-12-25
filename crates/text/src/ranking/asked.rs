//! What a ranked search asks for.

use super::lexemes;
use crate::dictionary::{Configuration, Room};
use crate::parser::Watch;

/// Words that stand at set distances from each other, or one alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phrase {
    /// The number of each word and how far it is behind the first.
    words: Vec<(u32, u32)>,
    /// How often it was asked for.
    times: u32,
}

impl Phrase {
    /// `words` as [`Phrase::words`] gives them.
    pub(super) fn new(words: Vec<(u32, u32)>, times: u32) -> Self {
        Self { words, times }
    }

    /// The number of each word and how far it is behind the first.
    pub fn words(&self) -> &[(u32, u32)] {
        &self.words
    }

    /// How often it was asked for.
    pub fn times(&self) -> u32 {
        self.times
    }
}

/// Words and phrases, any of which counts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    /// In order, each once.
    words: Vec<Box<[u8]>>,
    phrases: Vec<Phrase>,
    /// Whether one has several words.
    several: bool,
}

/// A word that is not in the list yet, by its place in the text of all.
type Raw = Vec<(Box<[u8]>, u32)>;

impl Asked {
    /// Reads what is asked for: the words of a text as `configuration` has them, those between
    /// double quotes as a phrase. A quote without another one is none.
    pub fn read<W: Watch>(
        configuration: Configuration,
        text: &str,
        mut watch: W,
    ) -> Result<Self, W::Stop> {
        let mut room = Room::default();
        let mut raw: Vec<Raw> = Vec::new();
        let mut rest = text;
        let mut quoted = false;
        while !rest.is_empty() {
            let end = match rest.find('"') {
                // The last one, which nothing closes.
                Some(at) if !quoted && !rest[at + 1..].contains('"') => rest.len(),
                Some(at) => at,
                None => rest.len(),
            };
            let mut phrase = Raw::new();
            let each = |watch: &mut &mut W, place, lexeme: &str| {
                watch.hold(lexeme.len() + 4 * size_of::<(Box<[u8]>, u32)>())?;
                phrase.push((lexeme.as_bytes().into(), place));
                Ok(())
            };
            lexemes(configuration, &rest[..end], &mut room, &mut watch, each)?;
            match quoted {
                true => raw.push(phrase),
                false => raw.extend(phrase.into_iter().map(|w| vec![w])),
            }
            rest = rest.get(end + 1..).unwrap_or("");
            quoted = !quoted;
        }
        raw.retain(|p| !p.is_empty());
        Ok(Self::of(raw))
    }

    fn of(raw: Vec<Raw>) -> Self {
        let mut words: Vec<Box<[u8]>> = raw.iter().flatten().map(|w| w.0.clone()).collect();
        words.sort_unstable();
        words.dedup();
        let number = |word: &[u8]| words.partition_point(|w| **w < *word) as u32;
        let mut phrases: Vec<Phrase> = raw
            .iter()
            .map(|p| {
                let first = p.first().map_or(0, |w| w.1);
                let words = p.iter().map(|(w, at)| (number(w), at - first));
                Phrase::new(words.collect(), 1)
            })
            .collect();
        phrases.sort_unstable_by(|a, b| a.words.cmp(&b.words));
        phrases.dedup_by(|again, kept| {
            let same = again.words == kept.words;
            if same {
                kept.times += again.times;
            }
            same
        });
        Self::with(words, phrases)
    }

    pub(super) fn with(words: Vec<Box<[u8]>>, phrases: Vec<Phrase>) -> Self {
        let several = phrases.iter().any(|p| p.words.len() > 1);
        Self {
            words,
            phrases,
            several,
        }
    }

    /// The words, in order, each once.
    pub fn words(&self) -> &[Box<[u8]>] {
        &self.words
    }

    /// What counts, each once.
    pub fn phrases(&self) -> &[Phrase] {
        &self.phrases
    }

    /// Whether where a text has a word counts.
    pub fn has_phrases(&self) -> bool {
        self.several
    }

    /// The number of a word.
    #[inline]
    pub(super) fn find(&self, word: &[u8]) -> Option<usize> {
        self.words.binary_search_by(|w| (**w).cmp(word)).ok()
    }
}

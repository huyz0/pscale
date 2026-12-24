//! A piece of a text with what a search found in it marked: `ts_headline`.

mod cover;
mod options;
mod pick;

pub use options::Options;

use crate::dictionary::{Configuration, Read, Room};
use crate::parser::{Kind, Watch};
use crate::query::{Item, Query};
use crate::steps::Steps;
use crate::vector::{LAST_PLACE, Stored};
use cover::Covers;
use std::cell::Cell;
use std::ops::Range;

/// No word of the query.
const NONE: u32 = u32::MAX;

/// A token of the text. One that several words of the query stand for is there
/// once for each, all but the first `repeated`.
#[derive(Clone, Debug)]
struct Word {
    at: u32,
    /// Tokens have at most 2,047 bytes.
    len: u16,
    /// The place of its lexeme.
    place: u16,
    /// The item of the query that stands for it.
    item: u32,
    kind: Kind,
    repeated: bool,
    /// What becomes of it.
    shown: Cell<Shown>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    No,
    Plain,
    Marked,
    /// It is in the headline as nothing, or as a space.
    Skipped,
    Space,
}

impl Word {
    /// Whether it is there for the query.
    fn counts(&self) -> bool {
        self.item != NONE && !self.repeated
    }

    /// Whether it is no word of its own.
    fn is_gap(&self) -> bool {
        self.kind == Kind::Blank || self.kind == Kind::Tag || self.is_whole()
    }

    /// Whether its parts follow it.
    fn is_whole(&self) -> bool {
        use Kind::{AsciiHyphened, Hyphened, NumHyphened, Url};
        matches!(self.kind, Url | NumHyphened | AsciiHyphened | Hyphened)
    }

    /// Whether a headline had better not begin or end with it.
    fn is_bad_end(&self, short: i32) -> bool {
        use Kind::{Decimal, Entity, Protocol, Scientific, Signed, Unsigned, Version};
        let number = matches!(
            self.kind,
            Scientific | Version | Decimal | Signed | Unsigned
        );
        let bad = number || self.is_gap() || matches!(self.kind, Protocol | Entity);
        (bad || i32::from(self.len) <= short) && !self.counts()
    }
}

/// Makes headlines. One that is used again allocates little.
#[derive(Debug, Default)]
pub struct Headliner {
    room: Room,
    words: Vec<Word>,
    /// The place of the last word, of the texts before too.
    place: u32,
    found: Found,
}

/// Where the words of the query are.
#[derive(Debug, Default)]
struct Found {
    /// For each item of the query, where its places start and end.
    items: Vec<(u32, u32)>,
    places: Vec<Stored>,
    /// The words that are there for the query, in order.
    words: Vec<u32>,
}

impl Headliner {
    /// Chooses the headline of a text. In a document of several, places go on
    /// from one to the next, as in Postgres.
    pub fn choose<W: Watch>(
        &mut self,
        configuration: Configuration,
        text: &str,
        query: Query<'_>,
        options: &Options,
        mut watch: W,
    ) -> Result<(), W::Stop> {
        self.words.clear();
        self.read(configuration, text, query, &mut watch)?;
        let steps = &mut Steps::new(watch);
        self.find(query, steps)?;
        let mut covers = Covers::new(&self.words, &self.found, query, steps)?;
        pick::pick(&self.words, options, &mut covers, steps)
    }

    /// The bytes that it keeps for the next text, all of which `choose` asked for.
    pub fn kept(&self) -> usize {
        let Found {
            items,
            places,
            words,
        } = &self.found;
        self.words.capacity() * size_of::<Word>()
            + items.capacity() * size_of::<(u32, u32)>()
            + places.capacity() * size_of::<Stored>()
            + words.capacity() * size_of::<u32>()
    }

    /// Before the first text of a document.
    pub fn start(&mut self) {
        self.place = 0;
    }

    /// Cuts the text into words.
    fn read<W: Watch>(
        &mut self,
        configuration: Configuration,
        text: &str,
        query: Query<'_>,
        watch: &mut W,
    ) -> Result<(), W::Stop> {
        // Most words of a text start otherwise than all of the query's.
        let mut starts = [false; 256];
        let mut wanted = vec![];
        watch.hold(query.len() * size_of::<(u32, crate::query::Word<'_>)>())?;
        for (n, item) in (0..).zip(query.iter()) {
            if let Item::Word(word) = item {
                match word.lexeme.first() {
                    Some(b) => starts[usize::from(*b)] = true,
                    None => starts = [true; 256],
                }
                wanted.push((n, word));
            }
        }
        let mut reader = configuration.read(text, &mut self.room, watch);
        let mut turns = 0;
        loop {
            // Room for the next token, before its lexeme is in the reader.
            let most = wanted.len().max(1);
            if self.words.capacity() - self.words.len() < most {
                let more = most.max(self.words.capacity()).max(32);
                let size = (self.words.len() + more) * size_of::<Word>();
                reader.watch().hold(size)?;
                self.words.reserve_exact(more);
            }
            if turns >= 1 << 14 {
                turns = 0;
                reader.watch().go_on()?;
            }
            let Some((token, read)) = reader.any()? else {
                return Ok(());
            };
            if read == Some(Read::TooLong) {
                continue;
            }
            let mut word = Word {
                at: (token.text.as_ptr() as usize - text.as_ptr() as usize) as u32,
                len: token.text.len() as u16,
                place: 0,
                item: NONE,
                kind: token.kind,
                repeated: false,
                shown: Cell::new(Shown::No),
            };
            if read.is_some() {
                self.place = self.place.saturating_add(1);
            }
            if let Some(Read::Lexeme(lexeme)) = read
                && lexeme.bytes().next().is_none_or(|b| starts[usize::from(b)])
            {
                turns += wanted.len();
                word.place = self.place.min(u32::from(LAST_PLACE)) as u16;
                let is = |w: &crate::query::Word<'_>| {
                    w.lexeme == lexeme.as_bytes()
                        || w.prefix && lexeme.as_bytes().starts_with(w.lexeme)
                };
                for (n, _) in wanted.iter().filter(|(_, w)| is(w)) {
                    word.item = *n;
                    self.words.push(word.clone());
                    word.repeated = true;
                }
            }
            if !word.repeated {
                self.words.push(word);
            }
        }
    }

    /// Lists where the words of the query are.
    fn find<W: Watch>(&mut self, query: Query<'_>, steps: &mut Steps<W>) -> Result<(), W::Stop> {
        let Found {
            items,
            places,
            words,
        } = &mut self.found;
        items.clear();
        places.clear();
        words.clear();
        let here = || self.words.iter().filter(|word| word.item != NONE);
        let count = here().count();
        steps.take(self.words.len())?;
        steps.grow(items, query.len())?;
        steps.grow(places, count)?;
        steps.grow(words, count)?;
        items.resize(query.len(), (0, 0));
        places.resize(count, [0; 2]);
        for word in here() {
            items[word.item as usize].1 += 1;
        }
        let mut next = 0;
        for (start, end) in &mut *items {
            next += *end;
            *start = next - *end;
            *end = *start;
        }
        for (n, word) in (0..).zip(&self.words) {
            if word.item == NONE {
                continue;
            }
            words.push(n);
            let (start, end) = &mut items[word.item as usize];
            let place = word.place.to_le_bytes();
            // Past the last place that there is, all are at it.
            if start == end || places[*end as usize - 1] != place {
                places[*end as usize] = place;
                *end += 1;
            }
        }
        Ok(())
    }

    /// The bytes of the headline.
    pub fn size(&self, options: &Options) -> usize {
        let mut size = 0;
        self.each(options, |part| {
            size += match part {
                Part::Of(option) => option.len(),
                Part::Text(text) => text.len(),
            }
        });
        size
    }

    /// Appends the headline of the text that it was chosen for.
    pub fn write(&self, text: &str, options: &Options, out: &mut Vec<u8>) {
        self.each(options, |part| {
            out.extend_from_slice(match part {
                Part::Of(option) => option.as_bytes(),
                Part::Text(part) => &text.as_bytes()[part],
            });
        });
    }

    fn each<'o>(&self, options: &'o Options, mut put: impl FnMut(Part<'o>)) {
        let (mut inside, mut some) = (false, false);
        for word in self.words.iter().filter(|word| !word.repeated) {
            let shown = word.shown.get();
            if shown == Shown::No {
                inside = false;
                continue;
            }
            if !inside && some {
                put(Part::Of(&options.delimiter));
            }
            (inside, some) = (true, true);
            let at = word.at as usize;
            let here = Part::Text(at..at + usize::from(word.len));
            match shown {
                Shown::Space => put(Part::Of(" ")),
                Shown::Plain => put(here),
                Shown::Marked => {
                    put(Part::Of(&options.start));
                    put(here);
                    put(Part::Of(&options.stop));
                }
                Shown::Skipped | Shown::No => {}
            }
        }
    }
}

/// A part of a headline.
enum Part<'o> {
    Of(&'o str),
    /// These bytes of the text.
    Text(Range<usize>),
}

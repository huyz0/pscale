//! Makes a vector of what a configuration reads in a text.

use super::{LAST_PLACE, MAX_PLACES, Place, Writer, head};
use crate::dictionary::{Configuration, MAX_LEXEME, Read, Room};
use crate::parser::Watch;
use crate::refused::Refused;
use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;

/// Collects the lexemes of texts. One that is used again allocates little.
#[derive(Debug, Default)]
pub struct Builder {
    room: Room,
    /// The lexemes, each once, one after the other.
    text: Vec<u8>,
    words: Vec<Word>,
    places: Vec<Next>,
    /// The number of a word and the upper half of its hash, from the place its
    /// hash says on; [`FREE`] where there is none.
    table: Vec<u64>,
    /// The place of the last word.
    place: u32,
    /// Whether a word was left out for its length.
    long: bool,
}

/// A lexeme.
#[derive(Clone, Copy, Debug)]
struct Word {
    /// Its first eight bytes, so that most comparisons need nothing else.
    head: u64,
    at: u32,
    len: u16,
    count: u16,
    /// Its first and last place among all.
    first: u32,
    last: u32,
}

/// A place and the number of the lexeme's next one.
#[derive(Clone, Copy, Debug)]
struct Next {
    place: Place,
    next: u32,
}

const FREE: u64 = u64::MAX;
/// The size of the table at first.
const SMALL: usize = 64;

impl Builder {
    /// Reads one more text. Between the words of one and the next there is a
    /// place that no word has. After a stop, [`Builder::clear`] forgets what it
    /// has read by then.
    pub fn read<W: Watch>(
        &mut self,
        configuration: Configuration,
        text: &str,
        watch: W,
    ) -> Result<(), W::Stop> {
        let mut room = std::mem::take(&mut self.room);
        let before = self.place;
        let mut some = false;
        let mut reader = configuration.read(text, &mut room, watch);
        let done = loop {
            // Before the next word, which is part of the reader's room.
            if let Err(stop) = self.widen(reader.watch()) {
                break Err(stop);
            }
            match reader.read() {
                Ok(Some((_, Read::Lexeme(lexeme)))) => {
                    self.place = self.place.saturating_add(1);
                    self.add(lexeme.as_bytes());
                    some = true;
                }
                Ok(Some((_, Read::Stop))) => self.place = self.place.saturating_add(1),
                Ok(Some((_, Read::TooLong))) => self.long = true,
                Ok(None) => break Ok(()),
                Err(stop) => break Err(stop),
            }
        };
        drop(reader);
        self.room = room;
        if some {
            self.place = self.place.saturating_add(1);
        } else {
            debug_assert!(self.place >= before);
        }
        done
    }

    /// The bytes it holds.
    pub fn size(&self) -> usize {
        self.text.capacity()
            + self.words.capacity() * size_of::<Word>()
            + self.places.capacity() * size_of::<Next>()
            + self.table.capacity() * 8
    }

    /// Makes room for one more word.
    #[inline]
    fn widen<W: Watch>(&mut self, watch: &mut W) -> Result<(), W::Stop> {
        widen(&mut self.text, MAX_LEXEME, watch)?;
        widen(&mut self.words, 1, watch)?;
        widen(&mut self.places, 1, watch)?;
        if self.table.len() < 2 * (self.words.len() + 1) {
            let size = (2 * self.table.len()).max(SMALL);
            if size > self.table.capacity() {
                watch.hold(8 * size)?;
            }
            self.grow(size);
        }
        Ok(())
    }

    fn add(&mut self, lexeme: &[u8]) {
        let hash = hash(lexeme);
        let mask = self.table.len() - 1;
        let mut slot = hash as usize & mask;
        let place = Place::new(self.place);
        loop {
            let found = self.table[slot];
            if found == FREE {
                break;
            }
            if found >> 32 == hash >> 32 {
                let n = found as u32 as usize;
                let word = self.words[n];
                if self.text[word.at as usize..][..usize::from(word.len)] == *lexeme {
                    self.again(n, place);
                    return;
                }
            }
            slot = (slot + 1) & mask;
        }
        self.table[slot] = hash >> 32 << 32 | self.words.len() as u64;
        let at = self.places.len() as u32;
        self.words.push(Word {
            head: head(lexeme),
            at: self.text.len() as u32,
            // Lexemes have at most 2,047 bytes.
            len: lexeme.len() as u16,
            count: 1,
            first: at,
            last: at,
        });
        self.places.push(Next { place, next: 0 });
        self.text.extend_from_slice(lexeme);
    }

    /// One more place for a word, unless it has 255 or the last there is.
    fn again(&mut self, n: usize, place: Place) {
        let word = &mut self.words[n];
        let last = self.places[word.last as usize].place;
        if usize::from(word.count) < MAX_PLACES - 1 && last.at() != LAST_PLACE {
            let at = self.places.len() as u32;
            self.places[word.last as usize].next = at;
            self.places.push(Next { place, next: 0 });
            word.last = at;
            word.count += 1;
        }
    }

    fn grow(&mut self, size: usize) {
        self.table.clear();
        self.table.reserve_exact(size);
        self.table.resize(size, FREE);
        for (n, word) in self.words.iter().enumerate() {
            let hash = hash(&self.text[word.at as usize..][..usize::from(word.len)]);
            let mut slot = hash as usize & (size - 1);
            while self.table[slot] != FREE {
                slot = (slot + 1) & (size - 1);
            }
            self.table[slot] = hash >> 32 << 32 | n as u64;
        }
    }

    /// Appends the vector to `out` and starts over. Gives whether a word was
    /// left out, for which Postgres has a notice.
    pub fn finish(&mut self, out: &mut Vec<u8>) -> Result<bool, Refused> {
        let Self {
            text,
            words,
            places,
            ..
        } = self;
        let lexeme = |word: &Word| &text[word.at as usize..][..usize::from(word.len)];
        words.sort_unstable_by(|a, b| a.head.cmp(&b.head).then_with(|| lexeme(a).cmp(lexeme(b))));
        let bytes = text.len() + 3 * words.len() + 2 * places.len();
        let mut writer = Writer::new(out, words.len(), bytes);
        for word in words.iter() {
            let mut at = word.first as usize;
            let of = (0..word.count).map(|_| {
                let next = places[at];
                at = next.next as usize;
                next.place
            });
            writer.push(lexeme(word), of);
        }
        let done = writer.finish();
        let long = self.long;
        self.clear();
        done.map(|()| long)
    }

    /// Forgets what was read, and memory for unusually much of it.
    pub fn clear(&mut self) {
        const KEPT: usize = 1 << 16;
        self.text.clear();
        self.text.shrink_to(KEPT);
        self.words.clear();
        self.words.shrink_to(KEPT / 32);
        self.places.clear();
        self.places.shrink_to(KEPT / 8);
        self.table.clear();
        self.table.shrink_to(KEPT / 8);
        self.place = 0;
        self.long = false;
    }
}

/// Makes room for so many more. The ones there are were held before.
#[inline]
fn widen<T, W: Watch>(all: &mut Vec<T>, more: usize, watch: &mut W) -> Result<(), W::Stop> {
    if all.capacity() - all.len() < more {
        let size = (2 * all.capacity()).max(all.len() + more).max(SMALL);
        watch.hold(size * size_of::<T>())?;
        all.reserve_exact(size - all.len());
    }
    Ok(())
}

/// Nobody can choose words whose hashes meet without knowing the seeds.
static SEEDS: LazyLock<[u64; 2]> = LazyLock::new(|| {
    let state = RandomState::new();
    [state.hash_one(0) | 1, state.hash_one(1)]
});

fn hash(lexeme: &[u8]) -> u64 {
    let [by, mut hash] = *SEEDS;
    hash ^= lexeme.len() as u64;
    let mix = |hash: u64, word: u64| {
        let wide = u128::from(hash ^ word) * u128::from(by);
        wide as u64 ^ (wide >> 64) as u64
    };
    let (words, rest) = lexeme.as_chunks::<8>();
    for word in words {
        hash = mix(hash, u64::from_le_bytes(*word));
    }
    mix(mix(hash, head(rest)), by)
}

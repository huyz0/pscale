//! Which indexes nothing reads, by the days on which the database was used.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

use pscale_catalog::Note;

/// Indexes that are looked at.
const MOST: usize = 1_024;
/// So many days old may be what is written of an index that is read.
const STALE: u32 = 7;
/// Days of use without a read, after which an index is listed: 35, and what a note may be behind.
const UNUSED: u32 = 35 + STALE;
/// What its note is about.
const ABOUT: &str = "read";

const WORDS: usize = 4;
type Bits = [u64; WORDS];

fn bit(index: u32) -> (usize, u64) {
    let at = index as usize % (WORDS * 64);
    (at / 64, 1 << (at % 64))
}

/// The indexes of one database, and when they were read. Two of 256 numbers apart count as one: an index
/// may then seem read, never unread.
#[derive(Default)]
pub(crate) struct Uses {
    /// The database was used since the last look.
    used: AtomicBool,
    /// Indexes read since then.
    read: [AtomicU64; WORDS],
    days: Mutex<Days>,
}

#[derive(Default)]
struct Days {
    /// Days with a use, and the last of them.
    used: u32,
    last: i64,
    /// The day of use, by its number, on which each index was read last, or was seen first.
    read: BTreeMap<u32, u32>,
    /// The indexes of partitions, each with that of `read` which it is a part of.
    parts: Vec<(u32, u32)>,
    /// Those read on the last day.
    today: Bits,
    /// The version of the catalog that `read` has the indexes of.
    version: Option<u64>,
    /// Not written yet.
    is_due: bool,
}

/// What a catalog has: indexes, and those of partitions, each with the index that it is a part of.
pub(super) type Indexes = (Vec<u32>, Vec<(u32, u32)>);

fn has(bits: &Bits, index: u32) -> bool {
    let (word, bit) = bit(index);
    bits.get(word).is_some_and(|w| w & bit != 0)
}

/// Sets `to` if it is not: who only reads it shares its cache line.
fn set(to: &AtomicU64, bit: u64) {
    if to.load(Relaxed) & bit == 0 {
        to.fetch_or(bit, Relaxed);
    }
}

impl Uses {
    fn days(&self) -> MutexGuard<'_, Days> {
        self.days.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A statement runs.
    pub(crate) fn begin(&self) {
        if !self.used.load(Relaxed) {
            self.used.store(true, Relaxed);
        }
    }

    /// Whether there may be something to write.
    pub(super) fn has_news(&self) -> bool {
        self.used.load(Relaxed) || self.days().is_due
    }

    /// A query runs that may read these indexes.
    pub(crate) fn reads(&self, indexes: &[u64]) {
        for i in indexes {
            let (word, bit) = bit(*i as u32);
            if let Some(w) = self.read.get(word) {
                set(w, bit);
            }
        }
    }

    pub(super) fn go_on(&self, notes: &[Note]) {
        let mut ours = notes.iter().filter(|n| n.table == 0 && n.about == ABOUT);
        if let Some(days) = ours.next().and_then(|n| Days::read(&n.says)) {
            *self.days() = days;
        }
    }

    /// Looks what was used since the last time: the note to write, if one is due. `today` is a number of days
    /// since any, and `indexes` those of the catalog of `version`.
    pub(super) fn look(
        &self,
        today: i64,
        version: u64,
        indexes: impl FnOnce() -> Indexes,
    ) -> Option<Note> {
        let mut days = self.days();
        if self.used.swap(false, Relaxed) {
            let read = self.read.each_ref().map(|w| w.swap(0, Relaxed));
            days.look(today, version, indexes, read);
        }
        days.is_due.then(|| Note {
            table: 0,
            about: ABOUT.to_string(),
            says: days.says(),
        })
    }

    /// The last note is written.
    pub(super) fn wrote_down(&self) {
        self.days().is_due = false;
    }

    /// On how many days of use index `id` was not read, if it is one to be listed.
    pub(crate) fn unread(&self, id: u32) -> Option<u32> {
        let new = self.read.each_ref().map(|w| w.load(Relaxed));
        let days = self.days();
        let is_part = |(own, of): &(u32, u32)| *of == id && has(&new, *own);
        if has(&new, id) || days.parts.iter().any(is_part) {
            return None;
        }
        let unread = days.used.checked_sub(*days.read.get(&id)?)?;
        (unread > UNUSED).then_some(unread)
    }
}

impl Days {
    fn look(&mut self, today: i64, version: u64, indexes: impl FnOnce() -> Indexes, read: Bits) {
        if self.version != Some(version) {
            let (mut all, parts) = indexes();
            all.sort_unstable();
            all.truncate(MOST);
            let now = self.used + u32::from(self.last != today);
            self.read.retain(|i, _| all.binary_search(i).is_ok());
            for i in all {
                self.read.entry(i).or_insert_with(|| {
                    self.is_due = true;
                    now
                });
            }
            self.parts = parts;
            self.parts.retain(|(_, of)| self.read.contains_key(of));
            self.version = Some(version);
        }
        if self.read.is_empty() {
            return;
        }
        if self.last != today {
            (self.last, self.used) = (today, self.used + 1);
            (self.today, self.is_due) = (Bits::default(), true);
        }
        let mut new = Bits::default();
        for ((new, read), today) in new.iter_mut().zip(read).zip(&mut self.today) {
            *new = read & !*today;
            *today |= read;
        }
        if new == Bits::default() {
            return;
        }
        let (used, is_due) = (self.used, &mut self.is_due);
        let mut read = |day: &mut u32| {
            *is_due |= used - *day >= STALE;
            *day = used;
        };
        for (i, day) in &mut self.read {
            if has(&new, *i) {
                read(day);
            }
        }
        for (own, of) in &self.parts {
            if has(&new, *own)
                && let Some(day) = self.read.get_mut(of)
            {
                read(day);
            }
        }
    }

    /// `used last index:day index:day ..`
    fn says(&self) -> String {
        let mut out = format!("{} {}", self.used, self.last);
        for (i, day) in &self.read {
            let _ = write!(out, " {i}:{day}");
        }
        out
    }

    fn read(says: &str) -> Option<Days> {
        let mut words = says.split(' ');
        let used = words.next()?.parse().ok()?;
        let last = words.next()?.parse().ok()?;
        let of = |w: &str| {
            let (i, day) = w.split_once(':')?;
            Some((i.parse().ok()?, day.parse::<u32>().ok()?.min(used)))
        };
        Some(Days {
            used,
            last,
            read: words.map(of).collect::<Option<_>>()?,
            ..Days::default()
        })
    }
}

//! What outlives a closed database and a new leader: a candidate's sums, written again only when what it
//! saved has doubled or halved.

use std::sync::PoisonError;
use std::sync::atomic::Ordering::Relaxed;

use pscale_catalog::Note;

use super::listed::ONCE;
use super::{Advice, COLUMNS, Candidate, MOST};

/// What a candidate has to have saved to be written: a tenth of what the smallest index costs.
const FLOOR: u64 = ONCE / 10;

/// A candidate as it is to be written.
pub(super) struct Due {
    of: Candidate,
    /// What it had saved then; nothing if its note goes.
    saved: u64,
}

impl Candidate {
    /// Whether what is written of it is too far from what it is.
    pub(super) fn is_due(&self) -> bool {
        let more = self.saved >= FLOOR && self.saved / 2 >= self.noted;
        more || self.noted > 0 && self.saved <= self.noted / 2
    }

    fn due(self) -> Due {
        let saved = if self.saved < FLOOR { 0 } else { self.saved };
        Due { of: self, saved }
    }

    /// The columns held equal, the one with a range, and whether no other may follow: `2,5<7!`.
    fn about(&self) -> String {
        let equal = self.equal().iter().map(u16::to_string);
        let mut out = equal.collect::<Vec<_>>().join(",");
        if let Some(r) = self.range() {
            out += &format!("<{r}");
        }
        if self.exact {
            out.push('!');
        }
        out
    }

    /// None if this code did not write it.
    fn read(note: &Note) -> Option<Candidate> {
        let (about, exact) = match note.about.strip_suffix('!') {
            Some(rest) => (rest, true),
            None => (&*note.about, false),
        };
        let (equal, range) = match about.split_once('<') {
            Some((equal, r)) => (equal, Some(r)),
            None => (about, None),
        };
        let equal = equal.split(',').filter(|c| !c.is_empty());
        let mut columns = [0; COLUMNS];
        let mut n = 0;
        for c in equal.chain(range) {
            *columns.get_mut(n)? = c.parse().ok()?;
            n += 1;
        }
        let mut sums = note.says.split(' ').map(|s| s.parse().ok());
        let mut sum = || sums.next().flatten();
        let [scans, read, found, entries, saved] = [sum()?, sum()?, sum()?, sum()?, sum()?];
        Some(Candidate {
            table: note.table,
            columns,
            equal: (n - usize::from(range.is_some())) as u8,
            range: range.is_some(),
            exact,
            scans,
            read,
            found,
            entries,
            saved,
            noted: saved,
        })
    }
}

impl Due {
    fn note(&self) -> Note {
        let c = &self.of;
        let says = match self.saved {
            0 => String::new(),
            saved => format!("{} {} {} {} {saved}", c.scans, c.read, c.found, c.entries),
        };
        Note {
            table: c.table,
            about: c.about(),
            says,
        }
    }
}

impl Advice {
    /// Goes on from what `notes` say.
    pub(crate) fn go_on(&self, notes: &[Note]) {
        self.uses.go_on(notes);
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        let ours = notes.iter().filter(|n| n.table != 0);
        for c in ours.filter_map(Candidate::read).take(MOST) {
            if self.kept.takes_one() {
                all.push(c);
                self.any.store(true, Relaxed);
            }
        }
    }

    /// Whether anything was learned that may have to be written.
    pub(super) fn has_news(&self) -> bool {
        self.due.load(Relaxed) || self.uses.has_news()
    }

    /// The candidates that are to be written. Those of a table that is gone go first.
    pub(super) fn due(&self, is_there: impl Fn(u32) -> bool) -> Vec<Due> {
        if !self.due.swap(false, Relaxed) {
            return Vec::new();
        }
        let mut gone = self.gone.lock().unwrap_or_else(PoisonError::into_inner);
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        let before = all.len();
        all.retain(|c| {
            let stays = is_there(c.table);
            if !stays && c.noted > 0 {
                gone.push(*c);
            }
            stays
        });
        self.kept.0.fetch_sub(before - all.len(), Relaxed);
        // One that left may have come back: what is written last counts.
        let left = gone.iter().map(|c| Due { of: *c, saved: 0 });
        let due = all.iter().filter(|c| c.is_due());
        left.chain(due.map(|c| c.due())).collect()
    }

    /// `due` is written, or could not be.
    pub(super) fn wrote_down(&self, due: &[Due], done: bool) {
        if !done {
            self.due.store(true, Relaxed);
            return;
        }
        let mut gone = self.gone.lock().unwrap_or_else(PoisonError::into_inner);
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        for d in due {
            gone.retain(|c| !c.is_same(&d.of));
            if let Some(c) = all.iter_mut().find(|c| c.is_same(&d.of)) {
                c.noted = d.saved;
            }
        }
    }

    /// The notes of `due`.
    pub(super) fn notes(due: &[Due]) -> Vec<Note> {
        due.iter().map(Due::note).collect()
    }
}

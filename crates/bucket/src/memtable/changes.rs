//! What was committed after a timestamp.

use std::ops::Bound;

use pscale_clock::Timestamp;

use super::{Memtable, Recent, Slot};

/// A range with more marks than this is long. To note thousands of writes costs those who write as much as a
/// look through some 40,000 keys costs the reader.
const LONG: usize = 40;

impl Memtable {
    /// The timestamp of the oldest version of `key` newer than `ts`: the
    /// first change a reader at `ts` did not see.
    pub fn first_after(&self, key: &[u8], ts: Timestamp) -> Option<Timestamp> {
        if self.newest <= ts {
            return None;
        }
        if let Some(found) = self.sheets.alone(key) {
            return found.filter(|v| v.ts > ts).map(|v| v.ts);
        }
        if let Some(first) = self.sheets.get(key).filter(|v| v.ts > ts) {
            return Some(first.ts);
        }
        let chain = self.keys.get(key)?;
        let i = chain.partition_point(|v| v.ts <= ts);
        chain.get(i).map(|v| v.ts)
    }

    /// Notes the last keys committed from now on, for [`Memtable::changed`] in long ranges, until nobody
    /// called this for some thousand writes. What that takes counts as bytes held, for as long as this
    /// memtable is.
    pub fn watch(&mut self) {
        let newest = self.newest;
        let recent = (self.recent).get_or_insert_with(|| Box::new(Recent::new(newest)));
        recent.ask(newest);
    }

    /// Whether the range has so many keys that it is worth to note what is written.
    pub fn is_long(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        self.marks(start, end).nth(LONG - 1).is_some()
    }

    /// Whether a key of the range has a version newer than `ts`. It looks at every key, unless no
    /// commit is as new, or there are more than the last keys committed and those reach back to `ts`.
    pub fn changed(&self, start: Bound<&[u8]>, end: Bound<&[u8]>, ts: Timestamp) -> bool {
        if self.newest <= ts {
            return false;
        }
        if let (Bound::Included(a), Bound::Included(b)) = (start, end)
            && a == b
        {
            return self.first_after(a, ts).is_some();
        }
        if self.sheets.range(start, end).any_after(ts) {
            return true;
        }
        let newer = |(_, chain): Slot<'_>| chain.last().is_some_and(|v| v.ts > ts);
        let mut range = self.both(start, end).0;
        let Some(recent) = self.recent.as_ref().filter(|r| r.reaches(ts)) else {
            return range.any(newer);
        };
        range.by_ref().take(recent.len()).any(newer)
            || range.next().is_some() && recent.any((start, end), ts)
    }

    /// The timestamp of the oldest delete of `key` at `ts` or later.
    pub fn first_delete_from(&self, key: &[u8], ts: Timestamp) -> Option<Timestamp> {
        // A sheet has no deletes.
        let chain = self.keys.get(key)?;
        let i = chain.partition_point(|v| v.ts < ts);
        let gone = chain[i..].iter().find(|v| v.value.is_none())?;
        Some(gone.ts)
    }
}

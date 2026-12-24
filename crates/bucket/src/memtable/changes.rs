//! What was committed after a timestamp.

use std::ops::Bound;

use pscale_clock::Timestamp;

use super::{Memtable, Slot};

impl Memtable {
    /// The timestamp of the oldest version of `key` newer than `ts`: the
    /// first change a reader at `ts` did not see.
    pub fn first_after(&self, key: &[u8], ts: Timestamp) -> Option<Timestamp> {
        if self.newest <= ts {
            return None;
        }
        let chain = self.keys.get(key)?;
        let i = chain.partition_point(|v| v.ts <= ts);
        chain.get(i).map(|v| v.ts)
    }

    /// Whether a key of the range has a version newer than `ts`. It looks at every key, unless no
    /// commit is as new.
    pub fn changed(&self, start: Bound<&[u8]>, end: Bound<&[u8]>, ts: Timestamp) -> bool {
        if self.newest <= ts {
            return false;
        }
        if let (Bound::Included(a), Bound::Included(b)) = (start, end)
            && a == b
        {
            return self.first_after(a, ts).is_some();
        }
        let newer = |(_, chain): Slot<'_>| chain.last().is_some_and(|v| v.ts > ts);
        self.range(start, end).any(newer)
    }

    /// The timestamp of the oldest delete of `key` at `ts` or later.
    pub fn first_delete_from(&self, key: &[u8], ts: Timestamp) -> Option<Timestamp> {
        let chain = self.keys.get(key)?;
        let i = chain.partition_point(|v| v.ts < ts);
        let gone = chain[i..].iter().find(|v| v.value.is_none())?;
        Some(gone.ts)
    }
}

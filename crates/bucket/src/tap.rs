//! A tap on a bucket's memory (decision OQ-78): what a range of keys had committed since a freeze,
//! and then each commit as it is applied, for whoever keeps something derived from the rows.
//!
//! It is taken and fed under the lock of the memory's owner. Emptying it needs no such lock.

use std::collections::BTreeSet;
use std::ops::Bound;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

use crate::memtable::{Memtable, VersionRef};
use crate::parts::Frozen;

mod feed;
mod log;

pub(crate) use feed::Taps;
use log::{Log, Place};

/// Versions copied at a time while the memory's owner holds its lock ([`Parts::copy`]), or fewer
/// once they are [`COPIED_BYTES`].
///
/// [`Parts::copy`]: crate::Parts::copy
pub const COPIED_AT_ONCE: usize = 1_024;
/// The bytes after which a copy lets go of the lock.
pub const COPIED_BYTES: usize = 1 << 20;

/// What a tap gives, in the order it is to be applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tapped<'a> {
    /// A row of the commit at `ts`; none of another commit comes between two of one.
    Row {
        /// When it was committed.
        ts: Timestamp,
        /// Its key.
        key: &'a [u8],
        /// Its new value; none if it was deleted.
        value: Option<&'a [u8]>,
    },
    /// The freeze logged at this index: what came before it is in its part, or an earlier one.
    Freeze(u64),
}

/// Rows copied from memory, in the order of their keys until they are sorted.
#[derive(Debug, Default)]
struct Copied {
    rows: Log,
    order: Vec<(Timestamp, Place)>,
}

impl Copied {
    fn bytes(&self) -> usize {
        self.rows.bytes() + size_of_val(&*self.order)
    }

    fn add(&mut self, key: &[u8], v: VersionRef<'_>) {
        self.order.push((v.ts, self.rows.row(v.ts, key, v.value)));
    }

    /// Adds the versions of the keys of `range` after the one `last` names, up to
    /// [`COPIED_AT_ONCE`] of them if it is to stop there; says the last one if there may be others.
    fn read(
        &mut self,
        table: &Memtable,
        range: &KeyRange,
        last: Option<Last>,
        stops: bool,
    ) -> Option<Last> {
        let (rows, bytes) = (self.order.len(), self.rows.bytes());
        let mut add = |key: &[u8], v: VersionRef<'_>| {
            self.add(key, v);
            let full = self.order.len() - rows >= COPIED_AT_ONCE
                || self.rows.bytes() - bytes >= COPIED_BYTES;
            (stops && full).then(|| (key.into(), v.ts))
        };
        let mut start = Bound::Included(&*range.start);
        if let Some((key, ts)) = &last {
            let full = table.after(key, *ts).find_map(|v| add(key, v));
            if full.is_some() {
                return full;
            }
            start = Bound::Excluded(key);
        }
        let end = range.end.as_deref();
        let end = end.map_or(Bound::Unbounded, Bound::Excluded);
        let mut chains = table.chains(start, end);
        chains.find_map(|(key, mut versions)| versions.find_map(|v| add(key, v)))
    }
}

/// The version a copy ended with.
type Last = (Box<[u8]>, Timestamp);

/// Some of what a tap has.
#[derive(Debug, Default)]
pub struct Taken {
    /// Copied from memory, by their commit; then the freeze that cut their part.
    copied: Copied,
    freeze: Option<u64>,
    /// Handed over by commits, after those.
    log: Log,
}

impl Taken {
    fn new(mut copied: Copied, freeze: Option<u64>, log: Log) -> Self {
        // Stable: the rows of a commit stay in the order of their keys.
        copied.order.sort_by_key(|(ts, _)| *ts);
        Self {
            copied,
            freeze,
            log,
        }
    }

    /// What `part` has for the keys of `range`, as a tap gives it: its commits, and its freeze.
    pub fn of(part: &Frozen, range: &KeyRange) -> Self {
        let mut rows = Copied::default();
        rows.read(part.table(), range, None, false);
        Self::new(rows, Some(part.index()), Log::default())
    }

    /// The bytes it holds.
    pub fn bytes(&self) -> usize {
        self.copied.bytes() + self.log.bytes()
    }

    /// Whether there is nothing.
    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    /// All of it, in order.
    pub fn iter(&self) -> impl Iterator<Item = Tapped<'_>> {
        let Copied { rows, order } = &self.copied;
        let copied = order.iter().map(|(_, place)| rows.at(*place));
        let freeze = self.freeze.map(Tapped::Freeze);
        copied.chain(freeze).chain(self.log.iter())
    }
}

/// Why a tap gives nothing, now or any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Untapped {
    /// Memory let go of a part after the freeze asked for.
    TooLate,
    /// More waited in it than it may hold.
    Full,
    /// The node skips commits that it cannot read.
    Skipped,
    /// The memory it was taken on is gone.
    Gone,
}

#[derive(Debug, Default)]
struct Waiting {
    log: Log,
    /// Bytes that its holder took and has yet to apply ([`Tap::keep`]).
    kept: usize,
    ended: Option<Untapped>,
    /// The part that took commits when the tap was taken, if a freeze cut it before it was copied.
    cut: Option<Arc<Frozen>>,
    copied: bool,
}

#[derive(Debug)]
struct Shared {
    range: Arc<KeyRange>,
    limit: usize,
    waiting: Mutex<Waiting>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Waiting {
    fn end(&mut self, why: Untapped) {
        self.ended.get_or_insert(why);
        // Its holder frees the part, not whoever holds the lock on the memory now.
        self.log = Log::default();
    }
}

/// The commits of a range since a freeze. Dropped, it costs commits nothing more.
#[derive(Debug)]
pub struct Tap {
    shared: Arc<Shared>,
    /// Parts from before it was taken, newest first.
    frozen: Vec<Arc<Frozen>>,
    /// What was copied of the part that took commits then, and the version it ends with.
    copy: Copied,
    last: Option<Last>,
}

impl Tap {
    /// The keys it is for.
    pub fn range(&self) -> &KeyRange {
        &self.shared.range
    }

    /// Bytes it holds: rows that wait in it, which its limit is for, those copied from memory, and the
    /// parts of the memory it is to give, which it keeps when their owner lets them go. One that ended
    /// frees the last two with the next [`Tap::take`].
    pub fn bytes(&self) -> usize {
        let waiting = self.shared.lock();
        let parts = self.frozen.iter().chain(&waiting.cut);
        let parts: usize = parts.map(|p| p.table().bytes()).sum();
        waiting.log.bytes() + self.copy.bytes() + parts
    }

    /// Why it ended, if it did.
    pub fn ended(&self) -> Option<Untapped> {
        self.shared.lock().ended
    }

    /// Its holder has `bytes` of what it took still to apply: they count towards the limit, as if they
    /// waited in it. A commit past that ends it.
    pub fn keep(&self, bytes: usize) {
        self.shared.lock().kept = bytes;
    }

    /// How often [`Tap::take`] is to be called for all that is in it now.
    pub fn takes(&self) -> usize {
        self.frozen.len() + 1
    }

    /// What is to be applied next, one part of the memory at a time; nothing once all there is
    /// was taken. One that ended has nothing more, though what it gave before is right. Commits go on
    /// meanwhile.
    ///
    /// # Panics
    ///
    /// If memory was not copied whole ([`Parts::copy`](crate::Parts::copy)).
    pub fn take(&mut self) -> Result<Taken, Untapped> {
        let mut waiting = self.shared.lock();
        if let Some(why) = waiting.ended {
            let cut = waiting.cut.take();
            drop(waiting);
            drop(cut);
            self.frozen = Vec::new();
            self.copy = Copied::default();
            return Err(why);
        }
        let range = &self.shared.range;
        if let Some(part) = self.frozen.pop() {
            drop(waiting);
            return Ok(Taken::of(&part, range));
        }
        assert!(waiting.copied, "the memory's owner copies the rest first");
        let cut = waiting.cut.take();
        let log = std::mem::take(&mut waiting.log);
        // Whoever commits waits for this lock, with the one on the memory held.
        drop(waiting);
        let mut copy = std::mem::take(&mut self.copy);
        if let Some(part) = cut {
            copy = Copied::default();
            copy.read(part.table(), range, None, false);
        }
        if !copy.order.is_empty() {
            // What came in while it was copied waits here too, up to the freeze if there was one.
            let new = log.iter().map_while(|e| match e {
                Tapped::Row { ts, key, .. } => Some((key, ts)),
                Tapped::Freeze(_) => None,
            });
            let new: BTreeSet<(&[u8], Timestamp)> = new.collect();
            let Copied { rows, order } = &mut copy;
            order.retain(|(ts, place)| match rows.at(*place) {
                Tapped::Row { key, .. } => !new.contains(&(key, *ts)),
                Tapped::Freeze(_) => false,
            });
        }
        Ok(Taken::new(copy, None, log))
    }
}

/// Copies the next versions of `active` for `tap`. Whether it has all.
pub(crate) fn copy(active: &Memtable, tap: &mut Tap) -> bool {
    let Tap {
        shared, copy, last, ..
    } = tap;
    let mut waiting = shared.lock();
    if waiting.copied || waiting.ended.is_some() {
        return true;
    }
    let from = last.take();
    *last = copy.read(active, &shared.range, from, true);
    waiting.copied = last.is_none();
    waiting.copied
}

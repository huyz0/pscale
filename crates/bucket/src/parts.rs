//! A bucket's memory: the memtable that takes commits and the frozen ones waiting to be folded
//! and dropped (decision OQ-58).
//!
//! A logged freeze cuts the memory at one point of the log on every node. The commits of one key
//! grow along the log, so its versions in a newer part are above those in an older one: a read
//! asks the parts newest first and stops at the first answer. Commits of different keys need not
//! (decision OQ-65): a prepared transaction's timestamp may be below commits logged before its
//! outcome, and its locks keep every other version of its keys away meanwhile.

use std::ops::{Bound, ControlFlow};
use std::sync::Arc;

use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

use crate::memtable::{ApplyError, Entry, Memtable, ScanVersions, VersionRef, Write};
use crate::sheet::Sheet;
use crate::tap::{self, Tap, Taps, Untapped};

/// A part of the memory no commit goes into any more: what one fold writes.
#[derive(Debug)]
pub struct Frozen {
    index: u64,
    table: Memtable,
}

impl Frozen {
    /// Whether it has a commit of a key in `range`.
    pub fn has(&self, range: &KeyRange) -> bool {
        let end = range.end.as_deref();
        let end = end.map_or(Bound::Unbounded, Bound::Excluded);
        let start = Bound::Included(&*range.start);
        self.table.chains(start, end).next().is_some()
    }

    /// The log index of the freeze that cut it.
    pub fn index(&self) -> u64 {
        self.index
    }

    /// Its versions.
    pub fn table(&self) -> &Memtable {
        &self.table
    }
}

/// The memory of one bucket.
#[derive(Debug, Default)]
pub struct Parts {
    active: Memtable,
    /// Oldest first.
    frozen: Vec<Arc<Frozen>>,
    /// The highest timestamp in a frozen part, or that a dropped one held: a commit above it is
    /// above every frozen version of its key, unasked.
    cut: Timestamp,
    frozen_bytes: usize,
    /// The last freeze whose part was let go.
    let_go: u64,
    taps: Taps,
}

/// Marks copied between two looks at whether it is enough: some microseconds.
const MARKS_AT_ONCE: usize = 32;

/// Keys to cut a range at, in no order, and how far the walk for them came ([`Parts::marks`]).
#[derive(Debug, Default)]
pub struct Marks {
    /// The keys.
    pub keys: Vec<Vec<u8>>,
    /// Parts that are done.
    parts: usize,
    /// The last key is of the part after those.
    within: bool,
}

impl Parts {
    /// No memory yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes held, frozen parts included, for the memory budget.
    pub fn bytes(&self) -> usize {
        self.active.bytes() + self.frozen_bytes
    }

    /// The highest commit timestamp in memory, or that it ever let go.
    pub fn newest(&self) -> Timestamp {
        self.active.newest().max(self.cut)
    }

    /// Versions held, frozen parts included.
    pub fn versions(&self) -> usize {
        let frozen = self.frozen.iter().map(|f| f.table.versions());
        self.active.versions() + frozen.sum::<usize>()
    }

    /// Adds to `found` the keys inside a range to cut it at, of every part ([`Memtable::marks`]).
    /// False if it stopped at `enough`, looked at every few keys: the next call goes on there.
    pub fn marks(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        found: &mut Marks,
        enough: impl Fn() -> bool,
    ) -> bool {
        let frozen = self.frozen.iter().map(|f| &f.table);
        for part in frozen.chain([&self.active]).skip(found.parts) {
            let last = found.keys.last().filter(|_| found.within).cloned();
            for k in part.marks(last.as_deref().map_or(start, Bound::Excluded), end) {
                found.keys.push(k.to_vec());
                found.within = true;
                if found.keys.len().is_multiple_of(MARKS_AT_ONCE) && enough() {
                    return false;
                }
            }
            found.parts += 1;
            found.within = false;
        }
        true
    }

    /// The part that takes commits.
    pub fn active(&self) -> &Memtable {
        &self.active
    }

    /// The frozen parts, oldest first.
    pub fn frozen(&self) -> &[Arc<Frozen>] {
        &self.frozen
    }

    /// Adds a committed version to the active part. One at or below the key's newest version, in
    /// whichever part, is refused.
    pub fn apply(
        &mut self,
        key: &[u8],
        ts: Timestamp,
        value: Option<&[u8]>,
    ) -> Result<(), ApplyError> {
        self.apply_owned(Box::from(key), ts, value.map(Box::from))
    }

    /// The same for a key and a value that nobody else needs.
    pub fn apply_owned(
        &mut self,
        key: Box<[u8]>,
        ts: Timestamp,
        value: Option<Box<[u8]>>,
    ) -> Result<(), ApplyError> {
        if ts <= self.cut
            && let Some(newest) = self.latest(&key).map(|v| v.ts)
            && ts <= newest
        {
            return Err(ApplyError::OutOfOrder { ts, newest });
        }
        if self.taps.is_empty() {
            return self.active.apply_owned(key, ts, value);
        }
        // A replay may bring a commit again: memory refuses it, and a tap has it already.
        if let Some(newest) = self.active.latest(&key).map(|v| v.ts)
            && ts <= newest
        {
            return Err(ApplyError::OutOfOrder { ts, newest });
        }
        let write = [(key, value)];
        self.taps.commit(ts, &write);
        let [(key, value)] = write;
        self.active.apply_owned(key, ts, value)
    }

    /// Adds one commit's versions, in rising order of their keys.
    pub fn apply_sorted(&mut self, ts: Timestamp, writes: Vec<Write>) -> Result<(), ApplyError> {
        if ts > self.cut {
            if !self.taps.is_empty() {
                self.taps.commit(ts, &writes);
            }
            return self.active.apply_sorted(ts, writes);
        }
        let mut writes = writes.into_iter();
        writes.try_for_each(|(key, value)| self.apply_owned(key, ts, value))
    }

    /// Adds rows of one commit that came in one piece ([`Memtable::apply_sheet`]).
    pub fn apply_sheet(&mut self, ts: Timestamp, sheet: &Arc<Sheet>) -> Result<(), ApplyError> {
        if ts > self.cut && self.taps.is_empty() {
            return self.active.apply_sheet(ts, sheet);
        }
        let rows = sheet.rows(0, sheet.len());
        let rows = rows.map(|(key, value)| (Box::from(key), Some(Box::from(value))));
        self.apply_sorted(ts, rows.collect())
    }

    /// The freeze logged at `index`: the active part, exactly the commits of earlier entries,
    /// becomes a frozen one. An empty part leaves nothing to fold.
    pub fn freeze(&mut self, index: u64) {
        if self.active.versions() == 0 {
            return;
        }
        let table = std::mem::take(&mut self.active);
        self.cut = self.cut.max(table.newest());
        self.frozen_bytes += table.bytes();
        let part = Arc::new(Frozen { index, table });
        self.taps.freeze(&part);
        self.frozen.push(part);
    }

    /// A tap on the keys of `range`: every version whose commit came after the freeze at
    /// `after`, and all later ones. It holds up to `limit` bytes of those that wait, and is whole once
    /// [`Parts::copy`] says so. Refused if a part from after that freeze was let go already.
    pub fn tap(&mut self, range: KeyRange, after: u64, limit: usize) -> Result<Tap, Untapped> {
        if after < self.let_go {
            return Err(Untapped::TooLate);
        }
        let from = self.frozen.partition_point(|f| f.index <= after);
        Ok(self.taps.add(range, limit, &self.frozen[from..]))
    }

    /// Copies some of the active part for `tap`, about [`COPIED_AT_ONCE`](crate::COPIED_AT_ONCE)
    /// versions, and says whether that was the last of it. Commits may be applied between two calls.
    pub fn copy(&self, tap: &mut Tap) -> bool {
        tap::copy(&self.active, tap)
    }

    /// Ends all taps, for `why`.
    pub fn end_taps(&mut self, why: Untapped) {
        self.taps.end(why);
    }

    /// Takes out the frozen parts that a fold up to the freeze at `through` covers, oldest first,
    /// up to the first one with a commit above `pinned`: a snapshot open there still looks for
    /// newer versions in memory. The caller drops them outside its lock, since freeing a part
    /// takes time in proportion to its size.
    #[must_use = "drop the parts outside the lock"]
    pub fn take_covered(&mut self, through: u64, pinned: Option<Timestamp>) -> Vec<Arc<Frozen>> {
        let n = self
            .frozen
            .iter()
            .take_while(|f| f.index <= through && pinned.is_none_or(|p| p >= f.table.newest()))
            .count();
        let gone: Vec<_> = self.frozen.drain(..n).collect();
        self.let_go = gone.last().map_or(self.let_go, |f| f.index);
        self.frozen_bytes -= gone.iter().map(|f| f.table.bytes()).sum::<usize>();
        gone
    }

    /// The lowest commit timestamp in the parts that no freeze up to `folded` cut.
    pub fn oldest_after(&self, folded: u64) -> Option<Timestamp> {
        let frozen = self.frozen.iter().filter(|f| f.index > folded);
        let frozen = frozen.filter_map(|f| f.table.oldest());
        frozen.chain(self.active.oldest()).min()
    }

    /// The parts, newest first.
    fn newest_first(&self) -> impl Iterator<Item = &Memtable> {
        std::iter::once(&self.active).chain(self.frozen.iter().rev().map(|f| &f.table))
    }

    /// The newest version of `key` in memory committed at or before `ts`.
    pub fn get(&self, key: &[u8], ts: Timestamp) -> Option<VersionRef<'_>> {
        self.newest_first().find_map(|p| p.get(key, ts))
    }

    /// [`Parts::get`] of each of `keys`, up to [`TOGETHER`](crate::TOGETHER), all at once.
    pub fn get_many<'a>(
        &'a self,
        keys: &[&[u8]],
        ts: Timestamp,
        seen: &mut [Option<VersionRef<'a>>],
    ) {
        self.newest_first().for_each(|p| p.get_many(keys, ts, seen));
    }

    /// The newest version of `key` in memory, whatever its timestamp.
    pub fn latest(&self, key: &[u8]) -> Option<VersionRef<'_>> {
        self.newest_first().find_map(|p| p.latest(key))
    }

    /// The timestamp of the oldest version of `key` in memory newer than `ts`.
    pub fn first_after(&self, key: &[u8], ts: Timestamp) -> Option<Timestamp> {
        self.oldest_first().find_map(|p| p.first_after(key, ts))
    }

    /// The timestamp of the oldest delete of `key` in memory at `ts` or later.
    pub fn first_delete_from(&self, key: &[u8], ts: Timestamp) -> Option<Timestamp> {
        self.oldest_first()
            .find_map(|p| p.first_delete_from(key, ts))
    }

    /// Notes the last keys committed from now on, for [`Parts::changed`] in long ranges.
    pub fn watch(&mut self) {
        self.active.watch();
    }

    /// Whether the range is a long one in what is written to.
    pub fn is_long(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        self.active.is_long(start, end)
    }

    /// Whether a key of the range has a version in memory newer than `ts`.
    pub fn changed(&self, start: Bound<&[u8]>, end: Bound<&[u8]>, ts: Timestamp) -> bool {
        self.newest_first().any(|p| p.changed(start, end, ts))
    }

    fn oldest_first(&self) -> impl Iterator<Item = &Memtable> {
        let frozen = self.frozen.iter().map(|f| &f.table);
        frozen.chain(std::iter::once(&self.active))
    }

    /// Every key in `[start, end)` with a version in memory, with the one visible at `ts`: a
    /// delete too, since it hides what the files hold.
    pub fn scan_versions<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        ts: Timestamp,
    ) -> Merged<'a> {
        let first = self.active.scan_versions(start, end, ts);
        if self.frozen.is_empty() {
            return Merged(Sources::One(first));
        }
        let rest = self
            .frozen
            .iter()
            .rev()
            .map(|f| f.table.scan_versions(start, end, ts));
        let heads = std::iter::once(first)
            .chain(rest)
            .filter_map(|mut from| from.next().map(|entry| Head { entry, from }))
            .collect();
        Merged(Sources::Many(heads))
    }

    /// The live values in memory visible at `ts` in the range, in key order.
    pub fn scan<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        ts: Timestamp,
    ) -> impl Iterator<Item = (&'a [u8], &'a [u8])> + 'a {
        self.scan_versions(start, end, ts)
            .filter_map(|e| Some((e.key, e.visible?.value?)))
    }
}

#[derive(Debug)]
struct Head<'a> {
    entry: Entry<'a>,
    from: ScanVersions<'a>,
}

#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "boxed, every scan would allocate, that of one key too"
)]
enum Sources<'a> {
    /// Nothing is frozen: no merge, no allocation.
    One(ScanVersions<'a>),
    /// Parts with entries left, newest first.
    Many(Vec<Head<'a>>),
}

/// The entries of every part in key order, one per key ([`Parts::scan_versions`]).
#[derive(Debug)]
pub struct Merged<'a>(Sources<'a>);

impl<'a> Merged<'a> {
    /// Calls `visit` until it breaks with each key left, the value visible, `None` for a delete,
    /// and whether there is a version visible at all. All of that fits in registers: by
    /// [`Entry`]s a long scan spends a fifth of its time on writing and reading them back.
    #[inline]
    pub fn visit(
        self,
        mut visit: impl FnMut(&'a [u8], Option<&'a [u8]>, bool) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        match self.0 {
            Sources::One(mut only) => only.visit(visit),
            many @ Sources::Many(_) => Merged(many).try_for_each(|e| {
                let value = e.visible.and_then(|v| v.value);
                visit(e.key, value, e.visible.is_some())
            }),
        }
    }
}

impl<'a> Iterator for Merged<'a> {
    type Item = Entry<'a>;

    fn next(&mut self) -> Option<Entry<'a>> {
        let heads = match &mut self.0 {
            Sources::One(only) => return only.next(),
            Sources::Many(heads) => heads,
        };
        let key = heads.iter().map(|h| h.entry.key).min()?;
        let mut out: Option<Entry<'a>> = None;
        // Newest part first: the first entry has the newest version, the first visible one is
        // the version read.
        heads.retain_mut(|h| {
            if h.entry.key != key {
                return true;
            }
            match &mut out {
                None => out = Some(h.entry),
                Some(o) => o.visible = o.visible.or(h.entry.visible),
            }
            match h.from.next() {
                Some(e) => {
                    h.entry = e;
                    true
                }
                None => false,
            }
        });
        out
    }
}

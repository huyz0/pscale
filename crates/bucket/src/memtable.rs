//! Committed versions, one chain per key, read at a timestamp.

use std::collections::{BTreeMap, BTreeSet, btree_map};
use std::fmt;
use std::ops::{Bound, ControlFlow};

use pscale_clock::Timestamp;
use pscale_sst::block::prefetch;
use smallvec::{SmallVec, smallvec};

/// Bytes charged per version on top of its key and value: the chain slot
/// and the map node, roughly. Used for the memory budget, not exactness.
const VERSION_OVERHEAD: usize = 48;

/// One new key in this many is kept as a mark to cut a range at, and to count it by. A prime: rows and
/// their index entries come in turns, and with a number that the turn divides, marks would fall on
/// some kinds of key only.
pub const KEYS_PER_MARK: usize = 1021;

#[derive(Debug)]
struct Version {
    ts: Timestamp,
    value: Option<Box<[u8]>>,
}

/// One write of a commit: a key and its new value, `None` for a delete.
pub type Write = (Box<[u8]>, Option<Box<[u8]>>);

impl Version {
    /// Bytes it is charged, without its key's.
    fn size(&self) -> usize {
        VERSION_OVERHEAD + self.value.as_ref().map_or(0, |v| v.len())
    }
}

/// Fewer writes than this are not worth a walk ([`Memtable::apply_sorted`]).
const SHORT_WALK: usize = 8;
/// How many writes are searched for one by one after a walk ended.
const REST: usize = 32;

/// How many keys further on [`Memtable::iter`] and a scan ask for.
const AHEAD: usize = 16;
/// A scan that ends within so many entries asks for none.
const SHORT_SCAN: usize = 4;
/// The cache lines of a value it asks for; the processor sees where a longer one goes on.
const LINES: usize = 4;

/// A key's versions, oldest first; one nearly always, which needs no allocation.
type Chain = SmallVec<[Version; 1]>;

/// One version as a reader sees it: its commit timestamp and its value, or
/// `None` for a delete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VersionRef<'a> {
    /// The commit timestamp.
    pub ts: Timestamp,
    /// The value, or `None` if this version deletes the key.
    pub value: Option<&'a [u8]>,
}

/// A key in a range read: the version visible at the read timestamp, if
/// any, and the newest version's timestamp, so a caller can tell that a
/// newer version exists (a write-write or rw-conflict).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// The key.
    pub key: &'a [u8],
    /// The newest version at or before the read timestamp.
    pub visible: Option<VersionRef<'a>>,
    /// The newest version's timestamp.
    pub newest: Timestamp,
}

/// A version the memtable refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyError {
    /// A version at or below the key's newest: the log was applied out of order.
    OutOfOrder {
        /// The timestamp offered.
        ts: Timestamp,
        /// The key's newest version.
        newest: Timestamp,
    },
    /// [`Timestamp::MAX`] is the read-everything snapshot, never a commit.
    ReservedTimestamp,
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApplyError::OutOfOrder { ts, newest } => {
                write!(
                    f,
                    "version at {ts} is not above the key's newest at {newest}"
                )
            }
            ApplyError::ReservedTimestamp => write!(f, "Timestamp::MAX is not a commit timestamp"),
        }
    }
}

impl std::error::Error for ApplyError {}

/// The memtable: committed versions in key order, oldest first per key.
#[derive(Debug, Default)]
pub struct Memtable {
    keys: BTreeMap<Box<[u8]>, Chain>,
    bytes: usize,
    versions: usize,
    newest: Timestamp,
    oldest: Option<Timestamp>,
    /// Every [`KEYS_PER_MARK`]th key in the order they came: about as many keys lie between two
    /// neighbours, whatever the keys are.
    marks: BTreeSet<Box<[u8]>>,
}

impl Memtable {
    /// An empty memtable.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes held, for the memory budget.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Versions held.
    pub fn versions(&self) -> usize {
        self.versions
    }

    /// The highest commit timestamp applied, whatever its key; zero when empty.
    pub fn newest(&self) -> Timestamp {
        self.newest
    }

    /// The lowest commit timestamp applied, whatever its key; none when empty.
    pub fn oldest(&self) -> Option<Timestamp> {
        self.oldest
    }

    /// Every version in the SST format's order: key ascending, then newest first. Keys and values
    /// lie where their commits left them, so those further on are asked for before they are used.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], VersionRef<'_>)> {
        let mut ahead = self.keys.iter();
        ahead.by_ref().take(AHEAD).for_each(|(k, c)| ask(k, c));
        let each = move |_: &(_, _)| ahead.next().into_iter().for_each(|(k, c)| ask(k, c));
        self.keys
            .iter()
            .inspect(each)
            .flat_map(|(key, chain)| chain.iter().rev().map(move |v| (&**key, version_ref(v))))
    }

    /// Adds a committed version; `None` is a delete. Versions of one key
    /// arrive in commit-timestamp order.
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
        if ts == Timestamp::MAX {
            return Err(ApplyError::ReservedTimestamp);
        }
        let version = Version { ts, value };
        let mut size = version.size();
        let marked = (self.keys.len() + 1).is_multiple_of(KEYS_PER_MARK);
        match self.keys.entry(key) {
            btree_map::Entry::Occupied(mut chain) => push(chain.get_mut(), version)?,
            btree_map::Entry::Vacant(place) => {
                size += place.key().len();
                if marked {
                    size += VERSION_OVERHEAD + place.key().len();
                    self.marks.insert(place.key().clone());
                }
                place.insert(smallvec![version]);
            }
        }
        self.count(ts, 1, size);
        Ok(())
    }

    /// Adds one commit's versions, in rising order of their keys. Rows that lie side by side here
    /// too, as a statement over a range of them leaves, are found by walking on from one to the
    /// next, not each from the top.
    pub fn apply_sorted(
        &mut self,
        ts: Timestamp,
        writes: impl IntoIterator<Item = Write>,
    ) -> Result<(), ApplyError> {
        if ts == Timestamp::MAX {
            return Err(ApplyError::ReservedTimestamp);
        }
        let mut writes = writes.into_iter().fuse();
        // A walk costs a search of its own, so one that led nowhere is not tried again at once.
        let mut rest = 0;
        while let Some(first) = writes.next() {
            let mut next = Some(first);
            if rest == 0 && writes.size_hint().0 >= SHORT_WALK {
                next = self.walk(ts, next, &mut writes)?;
                rest = REST;
            }
            rest = rest.saturating_sub(1);
            if let Some((key, value)) = next {
                self.apply_owned(key, ts, value)?;
            }
        }
        Ok(())
    }

    /// Adds `next` and those of `writes` after it while each is the key after the last one, and
    /// returns the first that is not.
    fn walk(
        &mut self,
        ts: Timestamp,
        mut next: Option<Write>,
        writes: &mut impl Iterator<Item = Write>,
    ) -> Result<Option<Write>, ApplyError> {
        let Some((first, _)) = &next else {
            return Ok(None);
        };
        let from = (Bound::Included(&**first), Bound::Unbounded);
        let mut chains = self.keys.range_mut::<[u8], _>(from);
        let (mut n, mut size, mut done) = (0, 0, Ok(()));
        while let Some((key, _)) = &next
            && let Some((_, chain)) = chains.next().filter(|(k, _)| *k == key)
        {
            let value = next.take().and_then(|(_, value)| value);
            let version = Version { ts, value };
            let bytes = version.size();
            done = push(chain, version);
            if done.is_err() {
                break;
            }
            (n, size) = (n + 1, size + bytes);
            next = writes.next();
        }
        if n > 0 {
            self.count(ts, n, size);
        }
        done.map(|()| next)
    }

    /// Notes `n` versions of `bytes` committed at `ts`.
    fn count(&mut self, ts: Timestamp, n: usize, bytes: usize) {
        self.bytes += bytes;
        self.versions += n;
        self.newest = self.newest.max(ts);
        self.oldest = Some(self.oldest.map_or(ts, |t| t.min(ts)));
    }

    /// Keys inside a range with about [`KEYS_PER_MARK`] keys between each and the next.
    pub fn marks<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = &'a [u8]> + 'a {
        let some = (!is_empty_range(start, end)).then(|| self.marks.range::<[u8], _>((start, end)));
        some.into_iter().flatten().map(|k| &**k)
    }

    /// The newest version of `key` committed at or before `ts`.
    pub fn get(&self, key: &[u8], ts: Timestamp) -> Option<VersionRef<'_>> {
        visible(self.keys.get(key)?, ts)
    }

    /// The newest version of `key`, whatever its timestamp.
    pub fn latest(&self, key: &[u8]) -> Option<VersionRef<'_>> {
        self.keys.get(key)?.last().map(version_ref)
    }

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

    /// The timestamp of the oldest delete of `key` at `ts` or later.
    pub fn first_delete_from(&self, key: &[u8], ts: Timestamp) -> Option<Timestamp> {
        let chain = self.keys.get(key)?;
        let i = chain.partition_point(|v| v.ts < ts);
        let gone = chain[i..].iter().find(|v| v.value.is_none())?;
        Some(gone.ts)
    }

    /// Every key in `[start, end)` that has a version, with the one visible at `ts`.
    pub fn scan_versions<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        ts: Timestamp,
    ) -> ScanVersions<'a> {
        ScanVersions {
            range: self.range(start, end),
            next: [None; 2 * AHEAD],
            given: 0,
            ts,
        }
    }

    /// The live values visible at `ts` in the range, in key order: keys whose
    /// visible version is a delete, or that have none, are skipped.
    pub fn scan<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        ts: Timestamp,
    ) -> impl Iterator<Item = (&'a [u8], &'a [u8])> + 'a {
        self.range(start, end).filter_map(move |(key, chain)| {
            let value = visible(chain, ts)?.value?;
            Some((&**key, value))
        })
    }

    /// The key with `keys` keys of the range from it on; none if the range has fewer.
    pub fn tail(&self, start: Bound<&[u8]>, end: Bound<&[u8]>, keys: usize) -> Option<&[u8]> {
        let mut range = self.range(start, end);
        range.nth_back(keys.saturating_sub(1)).map(|(k, _)| &**k)
    }

    /// The chains in a key range; an empty or inverted range yields nothing
    /// (`BTreeMap::range` would panic on it).
    fn range<'a>(&'a self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Chains<'a> {
        if is_empty_range(start, end) {
            let none: &[u8] = &[];
            return self
                .keys
                .range::<[u8], _>((Bound::Included(none), Bound::Excluded(none)));
        }
        self.keys.range::<[u8], _>((start, end))
    }
}

type Chains<'a> = btree_map::Range<'a, Box<[u8]>, Chain>;

type Slot<'a> = <Chains<'a> as Iterator>::Item;

/// The entries of a key range at a timestamp ([`Memtable::scan_versions`]).
#[derive(Debug)]
pub struct ScanVersions<'a> {
    range: Chains<'a>,
    /// Once it is more than a few entries long, the next ones: their places in the tree are
    /// asked for as they come in, and what those point to [`AHEAD`] entries before it is given.
    next: [Option<Slot<'a>>; 2 * AHEAD],
    given: usize,
    ts: Timestamp,
}

impl<'a> ScanVersions<'a> {
    /// The next key and its versions.
    #[inline]
    fn step(&mut self) -> Option<Slot<'a>> {
        if self.given < SHORT_SCAN {
            self.given += 1;
            return self.range.next();
        }
        if self.given == SHORT_SCAN {
            self.look_ahead();
        }
        let at = self.given % self.next.len();
        self.given += 1;
        if let Some(slot) = self.next[(at + AHEAD) % self.next.len()] {
            ask_newest(slot);
        }
        let new = self.range.next();
        new.into_iter().for_each(ask_place);
        std::mem::replace(&mut self.next[at], new)
    }

    /// Fills `next`, the entry to give first where [`ScanVersions::step`] goes on.
    #[inline(never)]
    fn look_ahead(&mut self) {
        let len = self.next.len();
        for (i, slot) in self.range.by_ref().take(len).enumerate() {
            ask_place(slot);
            self.next[(SHORT_SCAN + i) % len] = Some(slot);
        }
        let first = self.next[SHORT_SCAN..].iter().take(AHEAD);
        first.flatten().for_each(|&slot| ask_newest(slot));
    }

    /// See [`Merged::visit`](crate::Merged::visit).
    #[inline]
    pub(crate) fn visit(
        &mut self,
        mut visit: impl FnMut(&'a [u8], Option<&'a [u8]>, bool) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        while let Some((key, chain)) = self.step() {
            let version = seen(chain, self.ts);
            let value = version.and_then(|v| v.value.as_deref());
            visit(key, value, version.is_some())?;
        }
        ControlFlow::Continue(())
    }
}

impl<'a> Iterator for ScanVersions<'a> {
    type Item = Entry<'a>;

    #[inline]
    fn next(&mut self) -> Option<Entry<'a>> {
        let (key, chain) = self.step()?;
        Some(Entry {
            key,
            visible: visible(chain, self.ts),
            newest: chain.last().map_or(Timestamp::ZERO, |v| v.ts),
        })
    }
}

/// Asks for the memory of a key and its versions' values.
fn ask(key: &[u8], chain: &Chain) {
    prefetch(key.first());
    chain.iter().for_each(ask_value);
}

/// Asks for a key and its newest value, the one a scan nearly always reads: a key may have
/// thousands of others.
#[inline]
fn ask_newest((key, chain): Slot<'_>) {
    prefetch(key.first());
    chain.last().into_iter().for_each(ask_value);
}

/// Asks for where the tree says where a key and its versions are.
#[inline]
fn ask_place((key, chain): Slot<'_>) {
    prefetch(Some(key));
    prefetch(Some(chain));
}

#[inline]
fn ask_value(version: &Version) {
    let value = version.value.as_deref().unwrap_or_default();
    for line in value.chunks(64).take(LINES) {
        prefetch(line.first());
    }
}

fn is_empty_range(start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
    use Bound::{Excluded, Included, Unbounded};
    match (start, end) {
        (Unbounded, _) | (_, Unbounded) => false,
        (Included(s), Included(e)) => s > e,
        (Included(s) | Excluded(s), Excluded(e)) | (Excluded(s), Included(e)) => s >= e,
    }
}

/// Adds the newest version of a key.
fn push(chain: &mut Chain, version: Version) -> Result<(), ApplyError> {
    let newest = chain.last().map_or(Timestamp::ZERO, |v| v.ts);
    if version.ts <= newest {
        let ts = version.ts;
        return Err(ApplyError::OutOfOrder { ts, newest });
    }
    chain.push(version);
    Ok(())
}

fn version_ref(v: &Version) -> VersionRef<'_> {
    VersionRef {
        ts: v.ts,
        value: v.value.as_deref(),
    }
}

/// The newest version at or before `ts`: a walk from the newest end, which
/// is one step for a reader at the present.
#[inline]
fn seen(chain: &[Version], ts: Timestamp) -> Option<&Version> {
    chain.iter().rev().find(|v| v.ts <= ts)
}

#[inline]
fn visible(chain: &[Version], ts: Timestamp) -> Option<VersionRef<'_>> {
    seen(chain, ts).map(version_ref)
}

#[cfg(test)]
mod tests;

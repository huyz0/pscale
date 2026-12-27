//! Committed versions, one chain per key, read at a timestamp.

use std::collections::BTreeSet;
use std::ops::Bound;

use pscale_clock::Timestamp;
use pscale_sst::block::prefetch;
use recent::Recent;
use sheets::{Rows, Sheets};
use smallvec::{SmallVec, smallvec};

pub use refused::ApplyError;
use rows::Merged;
pub use scan::ScanVersions;
pub use tree::TOGETHER;
use tree::{End, Place, Tree};

mod changes;
mod point;
mod recent;
mod refused;
mod rows;
mod scan;
mod sheets;
mod tree;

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
/// The cache lines of a value it asks for; of a longer one the processor finds the
/// others itself, once it has waited for some.
const LINES: usize = 8;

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

/// The memtable: committed versions in key order, oldest first per key.
#[derive(Debug, Default)]
pub struct Memtable {
    keys: Tree<Chain>,
    /// What came in one piece where there was no key.
    sheets: Sheets,
    bytes: usize,
    versions: usize,
    newest: Timestamp,
    oldest: Option<Timestamp>,
    /// Every [`KEYS_PER_MARK`]th key in the order they came: about as many keys lie between two
    /// neighbours, whatever the keys are.
    marks: BTreeSet<Box<[u8]>>,
    /// Once asked for ([`Memtable::watch`]).
    recent: Option<Box<Recent>>,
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
        let (start, end) = (Bound::Unbounded, Bound::Unbounded);
        let all = self.keys.range(start, end);
        let mut ahead = all.clone();
        ahead.by_ref().take(AHEAD).for_each(|(k, c)| ask(k, c));
        let each = move |_: &Slot<'_>| ahead.next().into_iter().for_each(|(k, c)| ask(k, c));
        Merged::new(all.inspect(each), self.sheets.range(start, end))
            .flat_map(|k| k.versions().rev().map(move |v| (k.key, v)))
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
        let place = match self.keys.find(&key) {
            Ok(place) => place,
            Err(place) => {
                // Nearly every commit is above all those before it.
                if ts <= self.newest
                    && let Some(newest) = self.sheets.get(&key).map(|v| v.ts)
                    && ts <= newest
                {
                    return Err(ApplyError::OutOfOrder { ts, newest });
                }
                self.add_key(place, key, Version { ts, value });
                return Ok(());
            }
        };
        let version = Version { ts, value };
        let mut size = version.size();
        let chain = self.keys.at_mut(place).map(|(_, chain)| chain);
        chain.map_or(Ok(()), |chain| push(chain, version))?;
        if let Some(recent) = self.recent.as_mut().filter(|r| r.is_on()) {
            size += recent.add(key, ts);
        }
        self.count(ts, 1, size);
        Ok(())
    }

    /// Adds the first version of a key that goes in at `place`, and returns what [`Tree::insert`] does.
    #[inline]
    fn add_key(&mut self, place: Place, key: Box<[u8]>, version: Version) -> Option<Place> {
        let (ts, mut size) = (version.ts, version.size() + key.len());
        size += self.note_recent(&key, ts);
        // One that a sheet has is no new key. Only those that would be marks are looked for, which
        // leaves out as many of the marks as there are such keys among all.
        if (self.keys.len() + self.sheets.rows() + 1).is_multiple_of(KEYS_PER_MARK)
            && self.sheets.get(&key).is_none()
        {
            size += VERSION_OVERHEAD + key.len();
            self.marks.insert(key.clone());
        }
        self.sheets.mix(&key);
        let next = self.keys.insert(place, key, smallvec![version]);
        self.count(ts, 1, size);
        next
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
        if ts <= self.newest && !self.sheets.is_empty() {
            return writes.try_for_each(|(key, value)| self.apply_owned(key, ts, value));
        }
        // A walk costs a search of its own, so one that led nowhere is not tried again at once.
        let mut rest = 0;
        while let Some(first) = writes.next() {
            let mut next = Some(first);
            if rest == 0 && writes.size_hint().0 >= SHORT_WALK {
                next = self.walk(ts, next, &mut writes)?;
                rest = REST;
            }
            rest = rest.saturating_sub(1);
            while let Some((key, value)) = next.take() {
                match self.keys.find(&key) {
                    Ok(_) => self.apply_owned(key, ts, value)?,
                    Err(place) => next = self.fill(place, ts, (key, value), &mut writes),
                }
            }
        }
        Ok(())
    }

    /// Adds `next`, a new key that goes in at `place`, and those of `writes` after it while they go in behind
    /// it, before the next key there is: each but the first without a search from the top. Returns the first
    /// that does not.
    fn fill(
        &mut self,
        mut place: Place,
        ts: Timestamp,
        (mut key, mut value): Write,
        writes: &mut impl Iterator<Item = Write>,
    ) -> Option<Write> {
        let mut end = End::default();
        loop {
            let behind = self.add_key(place, key, Version { ts, value });
            let next = writes.next()?;
            match behind.filter(|p| self.keys.goes_on(*p, &next.0, &mut end)) {
                Some(p) => (place, (key, value)) = (p, next),
                None => return Some(next),
            }
        }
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
        let Ok(mut place) = self.keys.find(first) else {
            return Ok(next);
        };
        let (mut n, mut size, mut done) = (0, 0, Ok(()));
        while let Some((key, _)) = &next
            && let Some((_, chain)) = self.keys.at_mut(place).filter(|(k, _)| *k == &**key)
        {
            let (key, value) = next.take().expect("one is next");
            let version = Version { ts, value };
            let bytes = version.size();
            done = push(chain, version);
            if done.is_err() {
                break;
            }
            (n, size) = (n + 1, size + bytes);
            if let Some(recent) = self.recent.as_mut().filter(|r| r.is_on()) {
                size += recent.add(key, ts);
            }
            next = writes.next();
            place = self.keys.after(place);
        }
        if n > 0 {
            self.count(ts, n, size);
        }
        done.map(|()| next)
    }

    /// Notes that `key` was committed at `ts` if somebody asked for that, and returns the bytes it takes.
    #[inline]
    fn note_recent(&mut self, key: &[u8], ts: Timestamp) -> usize {
        let recent = self.recent.as_mut().filter(|r| r.is_on());
        recent.map_or(0, |r| r.add(Box::from(key), ts))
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

    /// Every key in `[start, end)` that has a version, with the one visible at `ts`.
    pub fn scan_versions<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        ts: Timestamp,
    ) -> ScanVersions<'a> {
        let (range, rows) = self.both(start, end);
        ScanVersions::new(range, rows, ts)
    }

    /// Every key in the range with all its versions, oldest first.
    pub(crate) fn chains<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = (&'a [u8], impl Iterator<Item = VersionRef<'a>>)> {
        self.keyed(start, end).map(|k| (k.key, k.versions()))
    }

    /// The versions of `key` newer than `ts`, oldest first.
    pub(crate) fn after(&self, key: &[u8], ts: Timestamp) -> impl Iterator<Item = VersionRef<'_>> {
        let chain = self.keys.get(key).map_or(&[][..], |c| c);
        let i = chain.partition_point(|v| v.ts <= ts);
        let first = self.sheets.get(key).filter(|v| v.ts > ts);
        first.into_iter().chain(chain[i..].iter().map(version_ref))
    }

    /// The live values visible at `ts` in the range, in key order: keys whose
    /// visible version is a delete, or that have none, are skipped.
    pub fn scan<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        ts: Timestamp,
    ) -> impl Iterator<Item = (&'a [u8], &'a [u8])> + 'a {
        let all = self.keyed(start, end);
        all.filter_map(move |k| Some((k.key, k.visible(ts)?.value?)))
    }

    /// The key with `keys` keys of the range from it on, or a few more; none if the range has fewer.
    pub fn tail(&self, start: Bound<&[u8]>, end: Bound<&[u8]>, keys: usize) -> Option<&[u8]> {
        if is_empty_range(start, end) {
            return None;
        }
        let sheets = self.sheets.nth_back(start, end, keys);
        self.keys.nth_back(start, end, keys).max(sheets)
    }

    /// What the tree and the sheets have in a key range.
    fn both<'a>(&'a self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> (Chains<'a>, Rows<'a>) {
        let rows = self.sheets.range(start, end);
        let range = match rows.is_all(start) {
            true => self.keys.none(),
            false => self.range(start, end),
        };
        (range, rows)
    }

    /// The chains in a key range; an empty or inverted range yields nothing.
    fn range<'a>(&'a self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Chains<'a> {
        if is_empty_range(start, end) {
            return self.keys.none();
        }
        self.keys.range(start, end)
    }
}

type Chains<'a> = tree::Range<'a, Chain>;

type Slot<'a> = <Chains<'a> as Iterator>::Item;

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

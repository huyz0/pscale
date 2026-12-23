//! Committed versions, one chain per key, read at a timestamp.

use std::collections::{BTreeMap, btree_map};
use std::fmt;
use std::ops::Bound;

use pscale_clock::Timestamp;
use smallvec::{SmallVec, smallvec};

/// Bytes charged per version on top of its key and value: the chain slot
/// and the map node, roughly. Used for the memory budget, not exactness.
const VERSION_OVERHEAD: usize = 48;

#[derive(Debug)]
struct Version {
    ts: Timestamp,
    value: Option<Box<[u8]>>,
}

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

    /// Every version in the SST format's order: key ascending, then newest first.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], VersionRef<'_>)> {
        self.keys
            .iter()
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
        let mut size = VERSION_OVERHEAD + version.value.as_ref().map_or(0, |v| v.len());
        match self.keys.entry(key) {
            btree_map::Entry::Occupied(mut chain) => {
                let chain = chain.get_mut();
                let newest = chain.last().map_or(Timestamp::ZERO, |v| v.ts);
                if ts <= newest {
                    return Err(ApplyError::OutOfOrder { ts, newest });
                }
                chain.push(version);
            }
            btree_map::Entry::Vacant(place) => {
                size += place.key().len();
                place.insert(smallvec![version]);
            }
        }
        self.bytes += size;
        self.versions += 1;
        self.newest = self.newest.max(ts);
        self.oldest = Some(self.oldest.map_or(ts, |t| t.min(ts)));
        Ok(())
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

/// The entries of a key range at a timestamp ([`Memtable::scan_versions`]).
#[derive(Debug)]
pub struct ScanVersions<'a> {
    range: Chains<'a>,
    ts: Timestamp,
}

impl<'a> Iterator for ScanVersions<'a> {
    type Item = Entry<'a>;

    fn next(&mut self) -> Option<Entry<'a>> {
        let (key, chain) = self.range.next()?;
        Some(Entry {
            key,
            visible: visible(chain, self.ts),
            newest: chain.last().map_or(Timestamp::ZERO, |v| v.ts),
        })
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

fn version_ref(v: &Version) -> VersionRef<'_> {
    VersionRef {
        ts: v.ts,
        value: v.value.as_deref(),
    }
}

/// The newest version at or before `ts`: a walk from the newest end, which
/// is one step for a reader at the present.
fn visible(chain: &[Version], ts: Timestamp) -> Option<VersionRef<'_>> {
    chain.iter().rev().find(|v| v.ts <= ts).map(version_ref)
}

#[cfg(test)]
mod tests;

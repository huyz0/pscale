//! Committed versions, one chain per key, read at a timestamp.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Bound;

use pscale_clock::Timestamp;

/// Bytes charged per version on top of its key and value: the chain slot
/// and the map node, roughly. Used for the memory budget, not exactness.
const VERSION_OVERHEAD: usize = 48;

#[derive(Debug)]
struct Version {
    ts: Timestamp,
    value: Option<Box<[u8]>>,
}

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
    keys: BTreeMap<Box<[u8]>, Vec<Version>>,
    bytes: usize,
    versions: usize,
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

    /// Adds a committed version; `None` is a delete. Versions of one key
    /// arrive in commit-timestamp order.
    pub fn apply(
        &mut self,
        key: &[u8],
        ts: Timestamp,
        value: Option<&[u8]>,
    ) -> Result<(), ApplyError> {
        if ts == Timestamp::MAX {
            return Err(ApplyError::ReservedTimestamp);
        }
        let version = Version {
            ts,
            value: value.map(Box::from),
        };
        let size = VERSION_OVERHEAD + value.map_or(0, <[u8]>::len);
        if let Some(chain) = self.keys.get_mut(key) {
            let newest = chain.last().map_or(Timestamp::ZERO, |v| v.ts);
            if ts <= newest {
                return Err(ApplyError::OutOfOrder { ts, newest });
            }
            chain.push(version);
            self.bytes += size;
        } else {
            self.keys.insert(Box::from(key), vec![version]);
            self.bytes += size + key.len();
        }
        self.versions += 1;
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

    /// Every key in `[start, end)` that has a version, with the one visible at `ts`.
    pub fn scan_versions<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        ts: Timestamp,
    ) -> impl Iterator<Item = Entry<'a>> + 'a {
        self.range(start, end).map(move |(key, chain)| Entry {
            key,
            visible: visible(chain, ts),
            newest: chain.last().map_or(Timestamp::ZERO, |v| v.ts),
        })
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
    fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> std::collections::btree_map::Range<'a, Box<[u8]>, Vec<Version>> {
        if is_empty_range(start, end) {
            let none: &[u8] = &[];
            return self
                .keys
                .range::<[u8], _>((Bound::Included(none), Bound::Excluded(none)));
        }
        self.keys.range::<[u8], _>((start, end))
    }

    /// Drops versions no reader at or after `horizon` can see: per key, all
    /// but the newest at or before it, and that one too if it is a delete.
    /// Returns the versions dropped.
    pub fn prune(&mut self, horizon: Timestamp) -> usize {
        let mut dropped = 0;
        let mut freed = 0;
        self.keys.retain(|key, chain| {
            let keep_from = match chain.iter().rposition(|v| v.ts <= horizon) {
                Some(i) if chain[i].value.is_none() => i + 1,
                Some(i) => i,
                None => 0,
            };
            for v in chain.drain(..keep_from) {
                freed += VERSION_OVERHEAD + v.value.as_ref().map_or(0, |b| b.len());
                dropped += 1;
            }
            if chain.is_empty() {
                freed += key.len();
                false
            } else {
                true
            }
        });
        self.bytes -= freed;
        self.versions -= dropped;
        dropped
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

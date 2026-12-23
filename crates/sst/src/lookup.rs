//! What one SST says about one key, and how a block's page gives it.

use bytes::Bytes;

use crate::block::{Block, Point, Search};
use crate::entry::Kind;
use crate::error::{Error, Result};
use crate::source::Sections;

/// What one SST says about a key at a read timestamp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// The newest version at or below the read timestamp is a row.
    Found {
        /// Its commit timestamp.
        ts: u64,
        /// The row bytes. They may lie in the block's page, which then lives as long as they do
        /// (a revoked page is freed once its last reader drops it): a caller that waits for
        /// anything with them in hand takes [`Lookup::detached`].
        value: Bytes,
    },
    /// The newest event at or below the read timestamp deletes the key.
    Deleted {
        /// The delete's timestamp.
        ts: u64,
        /// True for a range tombstone, which loses to a row at the same timestamp.
        range: bool,
    },
    /// Nothing in this SST at or below the read timestamp.
    Absent,
}

impl Lookup {
    /// The event's timestamp and a tie-breaker (a row beats a range tombstone at the same ts);
    /// `None` for `Absent`. Merging lookups across SSTs keeps the largest.
    pub fn rank(&self) -> Option<(u64, bool)> {
        match self {
            Lookup::Found { ts, .. } => Some((*ts, true)),
            Lookup::Deleted { ts, range } => Some((*ts, !range)),
            Lookup::Absent => None,
        }
    }

    /// The same, holding no page: the row's bytes are copied.
    pub fn detached(self) -> Self {
        match self {
            Lookup::Found { ts, value } => Lookup::Found {
                ts,
                value: Bytes::copy_from_slice(&value),
            },
            other => other,
        }
    }
}

/// The newer of a key's newest entry and its newest range tombstone.
pub(crate) fn newest(point: Option<Entry>, tomb: Option<u64>) -> Lookup {
    match (point, tomb) {
        (Some((pts, _)), Some(t)) if pts < t => Lookup::Deleted { ts: t, range: true },
        (Some((pts, Some(value))), _) => Lookup::Found { ts: pts, value },
        (Some((pts, None)), _) => Lookup::Deleted {
            ts: pts,
            range: false,
        },
        (None, Some(t)) => Lookup::Deleted { ts: t, range: true },
        (None, None) => Lookup::Absent,
    }
}

/// An entry's timestamp and value, `None` for a Delete.
pub(crate) type Entry = (u64, Option<Bytes>);

/// The entry a block holds for `(key, ts)`, which a `search` may have found the place of; its value
/// may hold the page.
#[inline]
pub(crate) fn entry_in<S: Sections>(
    page: S::Page,
    search: Option<Search>,
    key: &[u8],
    ts: u64,
) -> Result<Option<Entry>> {
    let bytes = page.as_ref();
    let block = Block::open(bytes)?;
    let found = match search {
        Some(s) => block.find_from(s, key, ts)?,
        None => block.find(key, ts)?,
    };
    let (ts, value) = match found {
        Point::At { ts, kind, value } => {
            // Where in the page the value, a part of it, lies.
            let from = value.as_ptr().addr() - bytes.as_ptr().addr();
            (ts, (kind == Kind::Put).then(|| from..from + value.len()))
        }
        Point::Absent => return Ok(None),
        Point::PastEnd => return Err(Error::Corrupt("block and fence disagree")),
    };
    Ok(Some((ts, value.map(|at| S::part(page, at)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups_rank_rows_over_range_tombstones_at_one_ts() {
        let row = Lookup::Found {
            ts: 5,
            value: Bytes::new(),
        };
        let range = Lookup::Deleted { ts: 5, range: true };
        let point = Lookup::Deleted {
            ts: 5,
            range: false,
        };
        assert!(row.rank() > range.rank());
        assert_eq!(row.rank(), point.rank());
        assert!(Lookup::Absent.rank() < range.rank());
    }
}

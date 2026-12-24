//! Where an index's segments go, and which of them a search reads a page at a time.

use std::sync::{Arc, Mutex, MutexGuard};

use lucene_mvcc::{Snapshot, VersionedIndex};
use pscale_cache::Cache;
use pscale_pager::{PageError, Watch};
use pscale_sst::Keyring;

use super::{IndexError, Result, guarded, lock};
use crate::memory::Room;
use crate::open::{open, open_paged};
use crate::pack::Placed;
use crate::{Error, PackDirectory, Pages};

/// Where a database's segments go: the large ones by page, if it has [`Pages`].
#[derive(Clone)]
pub struct Files {
    pub(super) room: Room,
    pub(super) pages: Option<Pages>,
}

impl From<&Room> for Files {
    /// Every segment is read whole.
    fn from(room: &Room) -> Self {
        Files {
            room: room.clone(),
            pages: None,
        }
    }
}

impl From<&Pages> for Files {
    /// Segments whose pack says so are read a page at a time, the others whole.
    fn from(pages: &Pages) -> Self {
        Files {
            room: pages.room().clone(),
            pages: Some(pages.clone()),
        }
    }
}

pub(super) fn unread(e: PageError) -> IndexError {
    match e.get().downcast_ref() {
        Some(Error::Revoked(db)) => Error::Revoked(*db).into(),
        _ => Error::Read(Box::new(e)).into(),
    }
}

impl Files {
    pub(crate) fn room(&self) -> &Room {
        &self.room
    }

    /// Fails if what was read of the heads until now may not have been there: after a revoke, or
    /// once the pages were closed.
    pub(crate) fn check(&self) -> Result<()> {
        self.room.check()?;
        let pages = self.pages.as_ref().map_or(Ok(()), Pages::check);
        pages.map_err(unread)
    }

    pub(super) async fn open(
        &self,
        cache: &Cache,
        keys: &dyn Keyring,
        placed: &[Placed],
    ) -> Result<Vec<PackDirectory>> {
        Ok(match &self.pages {
            Some(pages) => open_paged(cache, keys, pages, placed).await?,
            None => open(cache, keys, &self.room, placed).await?,
        })
    }

    /// Whether what is at `at` would be read by page.
    pub(super) fn pages(&self, at: &Placed) -> bool {
        self.pages.is_some() && at.region.paged > 0
    }

    /// A snapshot of `inner` at `ts`, and a watch over all that it reads by page.
    pub(super) fn watched(
        &self,
        paged: &Paged,
        inner: &VersionedIndex,
        ts: u64,
    ) -> Result<(Snapshot, Option<Watch>)> {
        loop {
            let (turn, dirs) = paged.now();
            let snapshot = guarded(|| inner.snapshot(ts))?;
            let Some(pages) = self.pages.as_ref().filter(|_| !dirs.is_empty()) else {
                if turn == paged.now().0 {
                    return Ok((snapshot, None));
                }
                continue;
            };
            let watch = pages.watch(dirs.iter().map(|d| &**d));
            // It has no other segment than were there throughout.
            if turn == paged.now().0 {
                return Ok((snapshot, Some(watch.map_err(unread)?)));
            }
        }
    }
}

/// The segments that are read by page, for searches to watch. One is here from before lucene-rust gets
/// it until after another took its place there, so that a search that sees the same twice, before
/// its snapshot and after, has all of the snapshot's.
#[derive(Default)]
pub(super) struct Paged(Mutex<(u64, Vec<Arc<PackDirectory>>)>);

impl Paged {
    fn now(&self) -> (u64, Vec<Arc<PackDirectory>>) {
        lock(&self.0).clone()
    }

    /// lucene-rust gets `dir` next.
    pub(super) fn add(&self, dir: &Arc<PackDirectory>) {
        if dir.space().is_some() {
            self.change().1.push(Arc::clone(dir));
        }
    }

    /// lucene-rust has none but `dirs` now. The others are for the caller to drop once it holds no lock:
    /// pages go with the last handle, which takes a while.
    #[must_use]
    pub(super) fn only<'a>(
        &self,
        dirs: impl Iterator<Item = &'a Arc<PackDirectory>>,
    ) -> Vec<Arc<PackDirectory>> {
        let paged = dirs.filter(|dir| dir.space().is_some());
        let paged = paged.cloned().collect();
        std::mem::replace(&mut self.change().1, paged)
    }

    /// Those that are here, for a change that a search beside it sees.
    fn change(&self) -> MutexGuard<'_, (u64, Vec<Arc<PackDirectory>>)> {
        let mut paged = lock(&self.0);
        paged.0 += 1;
        paged
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Refused;

    /// A search takes its snapshot again if the segments changed beside it.
    #[test]
    fn a_change_is_seen() {
        let paged = Paged::default();
        let turns = [(); 3].map(|()| {
            assert!(paged.only(std::iter::empty()).is_empty());
            paged.now().0
        });
        assert_eq!(turns, [1, 2, 3]);
    }

    #[test]
    fn a_revoke_shows_through_the_pages_errors() {
        let revoked = unread(PageError::new(Error::Revoked(1)));
        assert!(matches!(revoked, IndexError::Refused(Refused::Revoked)));
        let other = unread(PageError::new(Error::Crypto));
        assert!(
            matches!(other, IndexError::Storage(Error::Read(_))),
            "{other:?}"
        );
    }
}

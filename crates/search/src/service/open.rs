//! An index that is open for searches, and the tap that has what it lacks.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use lucene_mvcc::Change;
use pscale_bucket::{Manifest, Taken, Tap, Tapped, Untapped};
use pscale_fold::Rows;

use super::{Node, Read, Wanted};
use crate::index::Result;
use crate::set::{IndexKey, State};
use crate::{Files, IndexError, IndexSet, Refused, SearchIndex};

/// How often an open looks for newer files when a fold went by meanwhile.
const TRIES: usize = 5;

pub(super) struct Open {
    pub(super) index: Arc<SearchIndex>,
    pub(super) wanted: Arc<Wanted>,
    /// Shared with the database's other indexes as long as one of them is open.
    _files: Arc<Files>,
    tap: Tap,
}

/// What the row is to the index. A reader that panics has an index that cannot serve, and no more.
pub(super) fn read_row(read: &Read, key: &[u8], value: Option<&[u8]>) -> Result<Change> {
    let change = catch_unwind(AssertUnwindSafe(|| read(key, value)));
    let change = change.map_err(|_| IndexError::Panicked)?;
    change.map_err(IndexError::Rows)
}

/// Gives `index` the commits and freezes in `taken`.
pub(super) fn apply(index: &SearchIndex, read: &Read, taken: &Taken) -> Result<()> {
    let mut commit: Option<(u64, Vec<Change>)> = None;
    let give = |commit: &mut Option<(u64, Vec<Change>)>| match commit.take() {
        Some((ts, rows)) => index.apply(ts, rows),
        None => Ok(()),
    };
    for entry in taken.iter() {
        match entry {
            Tapped::Row { ts, key, value } => {
                let ts = ts.as_u64();
                if commit.as_ref().is_some_and(|(of, _)| *of != ts) {
                    give(&mut commit)?;
                }
                let change = read_row(read, key, value)?;
                commit
                    .get_or_insert_with(|| (ts, Vec::new()))
                    .1
                    .push(change);
            }
            Tapped::Freeze(at) => {
                give(&mut commit)?;
                index.freeze(at)?;
            }
        }
    }
    give(&mut commit)
}

impl Node {
    /// Reads the index `key` of `set` for whoever gives it the commits after the set's.
    pub(super) async fn load(
        &self,
        set: &IndexSet,
        key: IndexKey,
        wanted: &Wanted,
    ) -> Result<(Arc<Files>, SearchIndex)> {
        let files = self.files(key.0)?;
        let of = &wanted.definition;
        let index = SearchIndex::open(&self.cache, &*self.keys, &files, of, set, key);
        let index = index.await?;
        Ok((files, index))
    }

    /// The set in `manifest`, if searches may use the index `key` of it.
    fn usable(&self, manifest: &Manifest, key: IndexKey, wanted: &Wanted) -> Result<IndexSet> {
        let search = manifest.search.as_ref().ok_or(Refused::Building)?;
        let set = self.decode(manifest.bucket, search)?;
        let index = set.get(key).ok_or(Refused::Building)?;
        let lags = index.behind || set.position() != manifest.freeze_index;
        match index.state {
            State::Building => Err(Refused::Building.into()),
            _ if index.definition != wanted.version => Err(Refused::Building.into()),
            State::Invalid => Err(Refused::Invalid.into()),
            State::Ready if lags => Err(Refused::Behind.into()),
            State::Ready => Ok(set),
        }
    }

    pub(super) async fn open(
        &self,
        rows: &dyn Rows,
        key: IndexKey,
        wanted: &Arc<Wanted>,
    ) -> Result<Open> {
        let mut failed = None;
        for _ in 0..TRIES {
            // Held until all is read: nothing it names is deleted by this node before.
            let view = rows.files(&wanted.range.start).await;
            let view = view.map_err(IndexError::Rows)?;
            let view = view.ok_or(Refused::Building)?;
            let set = self.usable(view.manifest(), key, wanted)?;
            // Before the files, so that memory stays that was let go of otherwise.
            let tap = rows.tap(&wanted.range, set.position(), self.settings.tap);
            let tap = match tap.map_err(IndexError::Rows)? {
                Ok(tap) => tap,
                Err(Untapped::Skipped) => return Err(Refused::Behind.into()),
                Err(_) => continue,
            };
            match self.load(&set, key, wanted).await {
                Ok((files, index)) => {
                    return Ok(Open {
                        index: Arc::new(index),
                        wanted: Arc::clone(wanted),
                        _files: files,
                        tap,
                    });
                }
                // Another leader may have deleted them since.
                Err(e @ IndexError::Storage(_)) => failed = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(failed.unwrap_or(Refused::Behind.into()))
    }
}

impl Open {
    /// Whether it is as `wanted` says, and lacks nothing but what is in the tap.
    pub(super) fn serves(&self, wanted: &Wanted) -> bool {
        let lost = matches!(self.index.state(), Err(why) if why != Refused::CatchingUp);
        self.wanted.version == wanted.version && !lost && self.tap.ended().is_none()
    }

    /// Applies all that was committed when this was called. On an error it is of no use any more.
    fn drain(&mut self) -> Result<()> {
        for _ in 0..self.tap.takes() {
            let taken = self.tap.take().map_err(|_| Refused::Behind)?;
            apply(&self.index, &*self.wanted.read, &taken)?;
        }
        self.index.caught_up();
        self.index.state().map_err(Into::into)
    }

    /// Itself with all that was committed when this was called. It is given up otherwise, whatever went
    /// wrong: the tap has no longer what it did not apply.
    pub(super) fn drained(mut self) -> Result<Self> {
        self.drain()?;
        Ok(self)
    }

    /// Itself, with the commits and what the edits of the set brought.
    pub(super) async fn follow(self, node: &Node, set: &IndexSet) -> Result<Self> {
        let o = self.drained()?;
        match o.index.follow(&node.cache, &*node.keys, set).await {
            Err(e) if o.index.state().is_err() => Err(e),
            // A fold that it did not hear of yet, a merge, a read that failed: there is a next time.
            _ => Ok(o),
        }
    }
}

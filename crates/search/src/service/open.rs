//! An index that is open for searches, and the tap that has what it lacks.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use lucene_mvcc::Change;
use pscale_bucket::{Manifest, Taken, Tap, Tapped, Untapped};
use pscale_fold::Rows;

use super::part::Part;
use super::{Meaning, Node, Read, Stop};
use crate::index::Result;
use crate::set::Index;
use crate::set::{IndexKey, State};
use crate::{Files, IndexError, IndexSet, Refused, SearchIndex};

/// How often an open looks for newer files when a fold went by meanwhile.
const TRIES: usize = 5;

pub(super) struct Open {
    pub(super) index: Arc<SearchIndex>,
    of: Arc<Meaning>,
    /// Shared with the database's other indexes as long as one of them is open.
    _files: Arc<Files>,
    tap: Tap,
    /// What was taken from the tap, and how much of that is applied.
    left: Option<(Taken, usize)>,
    /// [`Settings::piece`](super::Settings::piece).
    piece: usize,
}

/// What the row is to the index. A reader that panics has an index that cannot serve, and no more.
pub(super) fn read_row(read: &Read, key: &[u8], value: Option<&[u8]>) -> Result<Change> {
    let change = catch_unwind(AssertUnwindSafe(|| read(key, value)));
    let change = change.map_err(|_| IndexError::Panicked)?;
    change.map_err(IndexError::Rows)
}

/// The rows of one commit that are to be applied.
#[derive(Default)]
struct Commit {
    ts: u64,
    rows: Vec<Change>,
}

impl Commit {
    fn give(&mut self, index: &SearchIndex) -> Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        index.apply(self.ts, std::mem::take(&mut self.rows))
    }
}

/// Gives `index` the commits and freezes in `taken` but for the first `from` of its entries, about `piece` bytes
/// of rows at a time. If it is to stop, how many it has then: a commit may be there in part, and nobody is to search it before the rest is.
pub(super) fn apply(
    index: &SearchIndex,
    read: &Read,
    taken: &Taken,
    from: usize,
    (piece, stop): (usize, Stop<'_>),
) -> Result<Option<usize>> {
    let mut commit = Commit::default();
    let mut bytes = 0;
    for (n, entry) in taken.iter().enumerate().skip(from) {
        if bytes >= piece {
            // One commit may be many pieces.
            commit.give(index)?;
            bytes = 0;
            if stop() {
                return Ok(Some(n));
            }
        }
        match entry {
            Tapped::Row { ts, key, value } => {
                if commit.ts != ts.as_u64() {
                    commit.give(index)?;
                    commit.ts = ts.as_u64();
                }
                commit.rows.push(read_row(read, key, value)?);
                bytes += key.len() + value.map_or(0, <[u8]>::len);
            }
            Tapped::Freeze(at) => {
                commit.give(index)?;
                index.freeze(at)?;
            }
        }
    }
    commit.give(index)?;
    Ok(None)
}

impl Node {
    /// Reads the index `key` of `set` for whoever gives it the commits after the set's.
    pub(super) async fn load(
        &self,
        set: &IndexSet,
        key: IndexKey,
        of: &Meaning,
    ) -> Result<(Arc<Files>, SearchIndex)> {
        let files = self.files(key.0)?;
        let index = SearchIndex::open(&self.cache, &*self.keys, &files, &of.definition, set, key);
        let index = index.await?;
        Ok((files, index))
    }

    /// The set in `manifest`, and what it says about the index `key`, if searches may use that.
    fn usable(&self, manifest: &Manifest, key: IndexKey) -> Result<(IndexSet, Arc<[u8]>)> {
        let search = manifest.search.as_ref().ok_or(Refused::Building)?;
        let set = self.decode(manifest.bucket, search)?;
        let index = set.get(key).ok_or(Refused::Building)?;
        let lags = lags(&set, index, manifest);
        match index.state {
            State::Building => Err(Refused::Building.into()),
            State::Invalid => Err(Refused::Invalid.into()),
            State::Ready if lags => Err(Refused::Behind.into()),
            State::Ready => {
                let about = Arc::clone(&index.about);
                Ok((set, about))
            }
        }
    }
}

/// Whether `index` of the `set` in `manifest` lacks rows that are in files: its own, or a fold that
/// brought no seals.
pub(super) fn lags(set: &IndexSet, index: &Index, manifest: &Manifest) -> bool {
    index.behind || set.position() != manifest.freeze_index
}

impl Part {
    /// The index as the set has it, and a tap on what was committed since.
    pub(super) async fn open(&self, rows: &dyn Rows, at: &[u8], key: IndexKey) -> Result<Open> {
        let mut failed = None;
        for _ in 0..TRIES {
            // Held until all is read: nothing it names is deleted by this node before.
            let view = rows.files(at).await;
            let view = view.map_err(IndexError::Rows)?;
            let view = view.ok_or(Refused::Building)?;
            let (set, about) = self.node.usable(view.manifest(), key)?;
            let of = self.meaning(key, &about).ok_or(Refused::Invalid)?;
            // Before the files, so that memory stays that was let go of otherwise.
            let tap = rows.tap(&of.range, set.position(), self.node.settings.tap);
            let tap = match tap.map_err(IndexError::Rows)? {
                Ok(tap) => tap,
                Err(Untapped::Skipped) => return Err(Refused::Behind.into()),
                Err(_) => continue,
            };
            match self.node.load(&set, key, &of).await {
                Ok((files, index)) => {
                    return Ok(Open {
                        index: Arc::new(index),
                        of,
                        _files: files,
                        tap,
                        left: None,
                        piece: self.node.settings.piece,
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
    /// Whether it lacks nothing but what is in the tap.
    pub(super) fn serves(&self) -> bool {
        let lost = matches!(self.index.state(), Err(why) if why != Refused::CatchingUp);
        !lost && self.tap.ended().is_none()
    }

    /// Applies all that was committed when this was called. If it is to stop before, the next goes on from there;
    /// after any other error it is of no use any more: the tap has no longer what it did not apply.
    pub(super) fn drain(&mut self, stop: Stop<'_>) -> Result<()> {
        let mut takes = self.tap.takes();
        loop {
            if let Some((taken, from)) = self.left.take() {
                if let Some(at) = apply(
                    &self.index,
                    &*self.of.read,
                    &taken,
                    from,
                    (self.piece, stop),
                )? {
                    self.tap.keep(taken.bytes());
                    self.left = Some((taken, at));
                    return Err(IndexError::Stopped);
                }
                self.tap.keep(0);
            }
            if takes == 0 {
                break;
            }
            takes -= 1;
            self.left = Some((self.tap.take().map_err(|_| Refused::Behind)?, 0));
        }
        self.index.caught_up();
        self.index.state().map_err(Into::into)
    }

    /// Itself, with the commits and what the edits of the set brought.
    pub(super) async fn follow(mut self, node: &Node, set: &IndexSet) -> Result<Self> {
        self.drain(&|| false)?;
        let o = self;
        match o.index.follow(&node.cache, &*node.keys, set).await {
            Err(e) if o.index.state().is_err() => Err(e),
            // A fold that it did not hear of yet, a merge, a read that failed: there is a next time.
            _ => Ok(o),
        }
    }
}

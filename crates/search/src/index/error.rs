//! What an operation on a [`SearchIndex`](super::SearchIndex) fails with.

use pscale_blob::BlobError;

/// Why an instance of an index does not serve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    /// It has yet to take commits of the log.
    #[error("the search index is catching up")]
    CatchingUp,
    /// It missed a commit, or could not seal: it is to be opened again.
    #[error("the search index is behind")]
    Behind,
    /// The rows from before it are still being indexed.
    #[error("the search index is being built")]
    Building,
    /// It has to be built anew.
    #[error("the search index is invalid")]
    Invalid,
    /// It no longer has the versions that the snapshot sees.
    #[error("the snapshot is older than what the search index keeps")]
    TooOld,
    /// Its database's key was revoked.
    #[error("the search index's database is revoked")]
    Revoked,
}

/// See the variants.
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    /// The instance does not serve this: a search scans the rows instead.
    #[error(transparent)]
    Refused(#[from] Refused),
    /// The database's budget, or the node's, has no room: `53200`.
    #[error("no memory for the search index")]
    Memory,
    /// The set went on in a way that this instance cannot follow: it is to be opened again.
    #[error("the search index went on without this instance: {0}")]
    Stale(&'static str),
    /// The set is of a log position that this instance has yet to reach.
    #[error("the search index has yet to reach the fold")]
    TooEarly,
    /// A seal, a merge or a write to a pack is under way that this would wait for: it changed
    /// nothing, and is to be called again.
    #[error("the search index is busy")]
    Busy,
    /// Reading or writing packs.
    #[error(transparent)]
    Storage(pscale_sst::Error),
    /// lucene-rust refused or failed.
    #[error(transparent)]
    Search(lucene_mvcc::Error),
    /// The rows could not be read from their store, or one of them by the index.
    #[error("the rows of the search index: {0}")]
    Rows(Box<dyn std::error::Error + Send + Sync>),
    /// Whoever asked wants no answer any more.
    #[error("asked to stop")]
    Stopped,
    /// The operation panicked.
    #[error("a panic in the search index")]
    Panicked,
}

/// Fails with an [`IndexError`].
pub type Result<T> = std::result::Result<T, IndexError>;

/// The object store's error beneath `e`, however deep lucene-rust put it.
fn cause<'e>(e: &'e (dyn std::error::Error + 'static)) -> Option<&'e BlobError> {
    let mut next = Some(e);
    while let Some(e) = next {
        if let Some(found) = e.downcast_ref() {
            return Some(found);
        }
        next = e.source();
    }
    None
}

impl From<BlobError> for IndexError {
    fn from(e: BlobError) -> Self {
        match e {
            BlobError::PagesExhausted => IndexError::Memory,
            BlobError::Revoked => Refused::Revoked.into(),
            e => IndexError::Storage(pscale_sst::Error::Read(Box::new(e))),
        }
    }
}

impl From<pscale_sst::Error> for IndexError {
    fn from(e: pscale_sst::Error) -> Self {
        match e {
            pscale_sst::Error::Revoked(_) => Refused::Revoked.into(),
            pscale_sst::Error::Read(e) => match e.downcast::<BlobError>() {
                Ok(e) => (*e).into(),
                Err(e) => IndexError::Storage(pscale_sst::Error::Read(e)),
            },
            e => IndexError::Storage(e),
        }
    }
}

impl From<lucene_mvcc::Error> for IndexError {
    fn from(e: lucene_mvcc::Error) -> Self {
        match cause(&e) {
            Some(BlobError::PagesExhausted) => return IndexError::Memory,
            Some(BlobError::Revoked) => return Refused::Revoked.into(),
            _ => {}
        }
        match e {
            lucene_mvcc::Error::Building => Refused::Building.into(),
            lucene_mvcc::Error::SnapshotTooOld { .. } => Refused::TooOld.into(),
            lucene_mvcc::Error::NotAttachable(why) => IndexError::Stale(why),
            e => IndexError::Search(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directory::told;

    /// A caller tells apart what to wait for from what is wrong with the index, also where
    /// lucene-rust met it first.
    #[test]
    fn a_refusal_shows_through_lucenes_errors() {
        let met = |e| -> IndexError {
            let e = lucene_store::Error::Io(told(e));
            lucene_mvcc::Error::Vectors(e.into()).into()
        };
        assert!(matches!(met(BlobError::PagesExhausted), IndexError::Memory));
        let revoked = met(BlobError::Revoked);
        assert!(matches!(revoked, IndexError::Refused(Refused::Revoked)));
        let other = met(BlobError::Integrity("a block".into()));
        assert!(matches!(other, IndexError::Search(_)));
    }
}

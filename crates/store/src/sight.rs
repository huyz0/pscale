//! What a statement that begins sees, found in as few turns at the store as can be: every turn
//! that must have the store alone keeps all other sessions waiting.

use pscale_clock::Timestamp;
use pscale_txn::{BeginOptions, Engine, LockMode, Memory, Step, TxnError, TxnId, View};

use crate::StoreError;
use crate::limits::Limits;
use crate::store::Store;
use crate::txn::Txn;
use crate::wait::Waits;

/// How a statement begins.
#[derive(Clone, Copy, Debug)]
pub struct Start<'a> {
    /// An object to lock first: all that the lock was waited for is in what the statement sees,
    /// unless its transaction has one snapshot.
    pub lock: Option<(&'a [u8], LockMode)>,
    /// A key whose version the statement asks for first.
    pub version_of: &'a [u8],
}

/// What a statement sees.
#[derive(Clone, Copy, Debug)]
pub struct Sight {
    /// Its view.
    pub view: View,
    /// The version of [`Start::version_of`] in it, where memory knows it at once; otherwise ask
    /// [`Txn::version_at`].
    pub version: Option<Timestamp>,
}

impl From<View> for Sight {
    fn from(view: View) -> Self {
        Sight {
            view,
            version: None,
        }
    }
}

impl Start<'_> {
    fn run(&self, e: &mut Engine, id: TxnId) -> Result<Step<Sight>, TxnError> {
        if let Some((key, mode)) = self.lock
            && let Step::Wait(n) = e.lock_object(id, key, mode)?
        {
            return Ok(Step::Wait(n));
        }
        e.statement(id)?;
        let view = e.view(id)?;
        let version = match e.shared_version(id, view, self.version_of) {
            Some(Memory::Has(ts)) => Some(ts),
            _ => None,
        };
        Ok(Step::Done(Sight { view, version }))
    }
}

impl Store {
    /// [`Store::begin`] with the transaction's first statement, in one turn. No [`Sight`] if the
    /// lock has to be waited for: [`Txn::start`] does.
    pub fn begin_with(
        &self,
        opts: BeginOptions,
        limits: Limits,
        start: Start<'_>,
    ) -> Result<(Txn, Option<Sight>), StoreError> {
        let (txn, sight) = self.begin_and(opts, limits, |e, id| start.run(e, id))?;
        let sight = sight?.done().map(|s| txn.sees(s));
        Ok((txn, sight))
    }
}

impl Txn {
    /// Starts a statement, and answers what it sees.
    pub async fn start(&self, start: Start<'_>) -> Result<Sight, StoreError> {
        let sight = self.wait(Waits::Lock, |e, id| start.run(e, id)).await?;
        Ok(self.sees(sight))
    }

    /// Whether it has a snapshot or has written.
    pub fn has_read(&self) -> Result<bool, StoreError> {
        self.alone(Engine::has_read)
    }

    /// Has this transaction, which has not read yet, see what one that began in the same group sees at
    /// its snapshot `ts`; false if none did. [`TxnError::SnapshotTooOld`] if that cannot be read any more.
    pub async fn see_as(&self, ts: Timestamp, db: u64) -> Result<bool, StoreError> {
        let see = |e: &mut Engine, id| Ok(Step::Done(e.snapshot_of(id, db, ts)?));
        match self.ask(Waits::Commit, see).await? {
            Memory::Has(seen) => Ok(seen),
            // Asked until the files are known.
            Memory::Below(_) => Err(TxnError::SnapshotTooOld.into()),
        }
    }

    fn sees(&self, s: Sight) -> Sight {
        Sight {
            view: self.numbered(s.view),
            ..s
        }
    }
}

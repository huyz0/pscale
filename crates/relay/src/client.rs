//! What the client's node keeps of a session, wherever that runs.

use std::io;

use pscale_wire::startup::Startup;
use pscale_wire::{Block, CancelFlag, Portable, Resume, TxStatus};

/// What the client's node keeps of a session, which outlives any node that runs it.
pub(crate) struct Client<W> {
    pub(crate) pid: u32,
    pub(crate) key: u32,
    pub(crate) flag: CancelFlag,
    pub(crate) startup: Startup,
    pub(crate) to: W,
    /// What the client sent and no session has taken.
    pub(crate) input: Vec<u8>,
    /// Bytes to come of a message that is answered already.
    pub(crate) discard: usize,
    /// The client has been told that its session began.
    pub(crate) began: bool,
    pub(crate) kept: Kept,
    /// The status last told.
    pub(crate) status: TxStatus,
    pub(crate) block: Block,
    pub(crate) skip: bool,
}

/// What a session takes along, up to the last `ReadyForQuery` the client was sent.
#[derive(Default)]
pub(crate) struct Kept {
    pub(crate) portable: Portable,
    /// Changes since.
    pub(crate) since: Vec<u8>,
}

impl Kept {
    /// Notes `changes`; `done` once a `ReadyForQuery` comes with them.
    pub(crate) fn note(&mut self, changes: &[u8], done: bool) -> io::Result<()> {
        if !done {
            self.since.extend_from_slice(changes);
            return Ok(());
        }
        self.settle()?;
        self.apply(changes)
    }

    pub(crate) fn apply(&mut self, changes: &[u8]) -> io::Result<()> {
        let r = self.portable.apply(changes);
        r.map_err(|_| io::Error::other("a session's state is malformed"))
    }

    /// The session handled all that it noted.
    pub(crate) fn settle(&mut self) -> io::Result<()> {
        let since = std::mem::take(&mut self.since);
        self.apply(&since)
    }
}

impl<W> Client<W> {
    /// How the session goes on, or none if it has not begun.
    pub(crate) fn resume(&self) -> Option<Resume> {
        self.began.then(|| Resume {
            portable: self.kept.portable.clone(),
            block: self.block,
            skip: self.skip,
        })
    }

    /// The session went on, or began.
    pub(crate) fn settled(&mut self) {
        (self.began, self.block, self.skip) = (true, Block::None, false);
    }
}

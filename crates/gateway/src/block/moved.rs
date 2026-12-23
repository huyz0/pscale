//! Blocks of sessions that move from node to node.

use pscale_wire::{Block as Resumed, moved};

use super::{Block, Modes, State};
use crate::error::Result;
use crate::guc::{Gucs, Saved};

impl Block {
    /// Goes on at `now` in the block of a session that ran elsewhere, whose transaction, if there
    /// was one, is lost.
    pub(crate) fn resume(&mut self, block: Resumed, modes: u8, gucs: &Gucs, now: i64) {
        let state = match block {
            Resumed::None => return,
            Resumed::Begun | Resumed::Lost => State::Block,
            Resumed::Failed => State::Failed,
        };
        self.start(state, Modes::read(modes), gucs, now);
        self.gone = block != Resumed::Begun;
        self.untold = block == Resumed::Lost;
    }

    /// Fails if the client is still to hear that its transaction is lost.
    pub(super) fn check_told(&self) -> Result<()> {
        if !self.untold {
            return Ok(());
        }
        Err(moved().into())
    }

    /// Whether its modes are all there is of it: no transaction, or a block that has only begun.
    pub(crate) fn is_bare(&self, gucs: &Gucs) -> bool {
        let unchanged = || self.before.as_ref().is_some_and(|b| gucs.is_at(b));
        match self.state {
            State::Idle => true,
            State::Block => {
                self.txn.is_none() && !self.gone && self.savepoints.is_empty() && unchanged()
            }
            State::Single | State::Implicit | State::Failed => false,
        }
    }

    /// The settings that a rollback of all of it would leave.
    pub(crate) fn before(&self) -> Option<&Saved> {
        self.before.as_ref()
    }
}

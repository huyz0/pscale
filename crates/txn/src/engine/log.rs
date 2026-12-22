//! The engine's side of the replicated log: a commit the log will never make, and a lost
//! leadership.

use super::Engine;
use crate::TxnId;
use crate::lock::LockTable;
use crate::ssi::Ssi;
use crate::txn::State;

impl Engine {
    /// The log will never commit `id`'s record (refused, or its window dropped): `id` ends as
    /// if it never committed, releasing its locks and waking readers of its keys. False if
    /// `id` was not committing.
    pub fn abort_committing(&mut self, id: TxnId) -> bool {
        if !matches!(
            self.txns.get(&id).map(|t| &t.state),
            Some(State::Committing(_))
        ) {
            return false;
        }
        let txn = self.remove(id).expect("committing");
        if let State::Committing(record) = &txn.state {
            for (key, _) in &record.writes {
                self.unpend(key, id);
            }
        }
        for key in &txn.locked {
            self.locks.release(key, id, None, &mut self.woken);
        }
        self.woken
            .extend(self.read_waits.remove(&id).unwrap_or_default());
        // Kept in SSI as committed: at worst a needless 40001 for another, never a miss.
        self.ssi.cleanup();
        true
    }

    /// The group's leadership moved, or its log refused a commit record: ends every open
    /// transaction (its next call fails with `NoSuchTxn`, which the session reports as `40001`,
    /// as on a leader change) and returns those whose
    /// record was already handed to the log, whose outcome is now unknown: each commits if
    /// its entry does, and then arrives by [`Engine::replay`] like any other. The memtable,
    /// the clock and the id sequence are kept, so no id is reused.
    ///
    /// Until the log has applied every entry this leader proposed, a new transaction could
    /// take a snapshot above a commit not yet applied: the caller begins none before then.
    pub fn step_down(&mut self) -> Vec<TxnId> {
        let unknown = self
            .txns
            .iter()
            .filter(|(_, t)| matches!(t.state, State::Committing(_)))
            .map(|(&id, _)| id)
            .collect();
        self.txns.clear();
        self.locks = LockTable::default();
        self.ssi = Ssi::new(self.settings.siread_budget);
        self.pending.clear();
        self.committing.clear();
        self.buffered = 0;
        self.read_waits.clear();
        self.insert_waits.clear();
        self.pins.clear();
        self.woken.clear();
        self.moves = super::row::Moves::default();
        unknown
    }
}

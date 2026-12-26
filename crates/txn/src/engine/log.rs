//! The engine's side of the replicated log: a commit the log will never make, and a lost
//! leadership.

use super::Engine;
use crate::TxnId;
use crate::ssi::Ssi;
use crate::txn::State;

impl Engine {
    /// The log will never have `id`'s commit or prepare (refused, or its window dropped): `id` ends as
    /// if it never committed, releasing its locks and waking readers of its keys. False if
    /// it had neither on its way.
    pub fn abort_committing(&mut self, id: TxnId) -> bool {
        let logged = self.txns.get(&id).map(|t| &t.state);
        if !matches!(logged, Some(State::Committing(_) | State::Preparing(_))) {
            return false;
        }
        let txn = self.remove(id).expect("just seen");
        self.give_up(id, &txn);
        // Kept in SSI as committed: at worst a needless 40001 for another, never a miss.
        self.ssi.cleanup();
        true
    }

    /// The group's leadership moved, or its log refused a commit record: ends every open
    /// transaction but the durably prepared ones (its next call fails with `NoSuchTxn`, which the session reports as `40001`,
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
            .filter(|(_, t)| match &t.state {
                State::Committing(_) | State::Preparing(_) => true,
                // It stands, but nobody may hear of it yet.
                State::Settling(s) => s.answer,
                _ => false,
            })
            .map(|(&id, _)| id)
            .collect();
        self.keep_prepared();
        self.ssi = Ssi::new(self.settings.siread_budget);
        self.read_waits.clear();
        self.pins.clear();
        self.woken.clear();
        self.moves.clear();
        unknown
    }

    /// Forgets everything applied, once stepped down: the log begins anew, and the files have what came
    /// before it. The clock and the ids go on.
    pub(crate) fn restart(&mut self) {
        self.txns.clear();
        self.keys.clear();
        self.buffered = 0;
        self.committing.clear();
        self.unplaced.clear();
        self.doubt = super::prepared::Doubt::default();
        self.settle.waiting.clear();
        self.data.restart();
    }
}

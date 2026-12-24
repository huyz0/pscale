//! Writes that a session sends to a part of its transaction without waiting for them. The question
//! whether that part is prepared goes another way and may be there first. It names how many
//! writes there are, and waits here for the last [Arrive in `model/TwoPhase.tla`]. So does one to a part
//! that has to hear of another's outcome first.

use pscale_sim::LogDisk;
use pscale_txlog::{Ciphers, Host, Node};

use crate::replica::Replica;
use crate::replica::message::{Message, Say};
use crate::{Branch, TxnError, TxnId};

/// Those of one part.
#[derive(Debug, Default)]
pub(super) struct Arrived {
    /// How many are done.
    writes: u64,
    /// Why one failed.
    failed: Option<TxnError>,
    /// The question that waits for the rest.
    asked: Option<Message>,
}

impl Replica {
    /// So many writes that nobody waited for are done in the part `b` here, and why one of them
    /// failed: the part does not prepare while that stands. A rollback to a savepoint may undo it.
    pub fn arrived<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        b: Branch,
        writes: u64,
        failed: Option<TxnError>,
        node: &mut Node<D, C>,
        host: &mut H,
    ) {
        if self.open_part(&b).is_none() {
            return;
        }
        let a = self.spread.arrived.entry(b).or_default();
        a.writes = writes;
        a.failed = failed;
        if let Some(m) = a.asked.take()
            && self.serves()
        {
            self.vote(m, node, host);
        }
    }

    /// Whether `m` asks to prepare a part before all of its writes are there. It is answered then.
    pub(super) fn is_early(&mut self, m: &Message) -> bool {
        let Say::Prepare(writes @ 1..) = m.say else {
            return false;
        };
        let a = self.spread.arrived.entry(m.to).or_default();
        let early = a.failed.is_none() && a.writes < writes;
        a.asked = early.then_some(*m);
        early
    }

    /// Whether the part `id`, asked by `m`, has to wait before it prepares. It is answered then.
    pub(super) fn waits(&mut self, id: TxnId, m: &Message) -> bool {
        let whom = self.engine.waits_as(id, &m.from);
        self.spread.held.extend(whom.map(|w| (m.to, (*m, w))));
        whom.is_some()
    }

    /// Asks those again whose wait is over.
    pub(super) fn ask_held<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        node: &mut Node<D, C>,
        host: &mut H,
    ) {
        let engine = &self.engine;
        let over = |_: &Branch, (_, whom): &mut (Message, TxnId)| !engine.is_undecided(*whom);
        let over: Vec<_> = self.spread.held.extract_if(.., over).collect();
        for (_, (m, _)) in over {
            self.vote(m, node, host);
        }
    }

    /// Why a write that nobody waited for failed in the part `b`.
    pub(super) fn why_failed(&self, b: &Branch) -> Option<TxnError> {
        self.spread.arrived.get(b)?.failed
    }
}

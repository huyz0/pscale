//! What the leaders of the groups in one transaction tell each other (decision OQ-65). The caller
//! carries each message to whichever node leads [`Message::to`]'s group, or to every member; any
//! may be lost, repeated or late.

use std::time::Duration;

use pscale_clock::Timestamp;

use crate::{Branch, Chain, TxnError};

/// One message about one part of a transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    /// The part it is for.
    pub to: Branch,
    /// The part whose leader sends it.
    pub from: Branch,
    /// The transaction's database.
    pub db: u64,
    /// What it says.
    pub say: Say,
}

/// What a [`Message`] says. The deciding part is one side of every message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Say {
    /// Prepare, and say how it went, once this many writes that nobody waited for are done there
    /// ([`Replica::arrived`](crate::Replica::arrived)).
    Prepare(u64),
    /// Are you prepared? From a new leader of the deciding group: a part that is not never will be.
    Status,
    /// Durably prepared, at this timestamp.
    Yes(Timestamp),
    /// Not prepared, now or ever, and what the client is to hear: `40001` of a part that is gone.
    No(TxnError),
    /// The transaction committed at this timestamp, durably.
    Commit(Timestamp),
    /// It never will.
    Abort,
    /// The commit is in this part's log.
    Ack,
    /// What became of the transaction?
    Inquire,
}

/// A transaction's name wherever it has a part: the node its session is on, when that started, and
/// a number there. It does not change when the first write moves who coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TxnName {
    /// The session's node.
    pub node: u64,
    /// Its start: a restarted node keeps nothing of before.
    pub start: u64,
    /// The transaction there.
    pub number: u64,
}

/// How a transaction waits, through others of its group, for one that may wait in another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Way {
    /// The part that waits, at the leader that saw it.
    pub part: Branch,
    /// From it on, each waits for the next.
    pub chain: Chain,
}

/// Whose deadlock a [`Probe`] is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seeker {
    /// The transaction that waits.
    pub name: TxnName,
    /// Its part where it waits: who asks, and hears.
    pub part: Branch,
    /// Which of the leader's rounds of questions: answers to another are too late.
    pub round: u64,
}

/// Where a [`Probe`] goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// To each group the transaction has a part in. The node its session is on knows them; a caller
    /// may ask every group of the database instead.
    Txn(TxnName),
    /// To the group of this part.
    Part(Branch),
}

/// One question or answer in the search for a deadlock over groups (decision OQ-68). Any may be
/// lost, repeated or late.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    /// Where it goes.
    pub to: Place,
    /// Whose search it is.
    pub from: Seeker,
    /// What it says.
    pub seek: Seek,
}

/// What a [`Probe`] says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seek {
    /// Whom does the transaction it goes to wait for? One that does not wait gives no answer.
    Whom,
    /// This one waits for each of those.
    Waits(TxnName, Vec<(TxnName, Way)>),
    /// The seeker's cycle: is this way in it, by number, still there? It asks for so long at most.
    Still(usize, Way, Duration),
    /// It is, and nobody on it will be the victim of this cycle.
    Granted(usize),
}

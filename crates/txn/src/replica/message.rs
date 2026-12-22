//! What the leaders of the groups in one transaction tell each other (decision OQ-65). The caller
//! carries each message to whichever node leads [`Message::to`]'s group, or to every member; any
//! may be lost, repeated or late.

use pscale_clock::Timestamp;

use crate::{Branch, TxnError};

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
    /// Prepare, and say how it went.
    Prepare,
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

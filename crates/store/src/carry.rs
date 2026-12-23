//! What the leaders of groups with parts of one transaction tell each other (decision OQ-65), and
//! their search for deadlocks (OQ-68): at once between two that this node leads, else by the nodes'
//! links.

use std::sync::Arc;

use pscale_raft::NodeId;
use pscale_txlog::GroupId;
use pscale_txn::wire::Wire;
use pscale_txn::{Branch, Message, Place, Probe, Say, TxnError, TxnId};

use crate::StoreError;
use crate::group::State;
use crate::member::Member;
use crate::part::Remote;
use crate::store::Store;

/// The first byte of a message to other groups; one of the log begins with its format, a small
/// number.
pub(crate) const ACROSS: u8 = 0xff;
/// The second: whether what follows is of a commit, or of the search for a deadlock.
const COMMIT: u8 = 0;
const SEARCH: u8 = 1;

/// Something for another group's leader.
#[derive(Debug)]
pub(crate) enum Said {
    Commit(Message),
    Search(Probe),
}

impl Said {
    /// The group it is for; none for whichever the transaction has parts in.
    fn group(&self) -> Option<GroupId> {
        match self {
            Said::Commit(m) => Some(m.to.group),
            Said::Search(p) => match p.to {
                Place::Part(b) => Some(b.group),
                Place::Txn(_) => None,
            },
        }
    }

    fn is_ack(&self) -> bool {
        matches!(self, Said::Commit(m) if m.say == Say::Ack)
    }

    /// Writes it over `out`.
    fn encode(&self, out: &mut Vec<u8>) {
        out.clear();
        out.push(ACROSS);
        match self {
            Said::Commit(m) => {
                out.push(COMMIT);
                m.put(out);
            }
            Said::Search(p) => {
                out.push(SEARCH);
                p.put(out);
            }
        }
    }

    /// Reads what [`Said::encode`] wrote after the first byte.
    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let (kind, rest) = bytes.split_first()?;
        match *kind {
            COMMIT => Message::read(rest).map(Said::Commit),
            SEARCH => Probe::read(rest).map(Said::Search),
            _ => None,
        }
    }
}

impl Member {
    /// Sends what is for groups that other nodes lead.
    pub(crate) fn tell(&self, said: &[(Option<NodeId>, Said)]) {
        let mut bytes = Vec::new();
        for (leader, s) in said {
            s.encode(&mut bytes);
            match (leader, s.group()) {
                // Until it comes the deciding group only remembers the outcome.
                (Some(n), _) if s.is_ack() => self.peers.send_later(*n, &bytes),
                (Some(n), _) => self.peers.send(*n, &bytes),
                (None, Some(g)) => self.peers.tell(g, &bytes),
                (None, None) => self.peers.tell_all(&bytes),
            }
        }
    }
}

impl State {
    /// Takes along what the groups have to say to others until nobody has. Only a transaction over
    /// several groups has them say anything.
    pub(crate) fn carry(&mut self) {
        let mut at = 0;
        let mut silent = 0;
        while silent < self.groups.len() && !self.stopped {
            let r = &mut self.groups[at].replica;
            let (messages, probes) = (r.take_messages(), r.take_probes());
            silent += 1;
            if !messages.is_empty() || !probes.is_empty() {
                silent = 0;
            }
            messages.into_iter().for_each(|m| self.say(Said::Commit(m)));
            probes.into_iter().for_each(|p| self.say(Said::Search(p)));
            at = (at + 1) % self.groups.len();
        }
    }

    /// Gives `said` to the group it is for if this node serves it, and else to the links.
    fn say(&mut self, said: Said) {
        if !self.hear(&said) && self.linked {
            let raft = said.group().and_then(|g| self.node.raft(g));
            let leader = raft.and_then(|r| r.leader());
            self.said.push((leader, said));
        }
    }

    /// Whether `said` was for groups served here alone, which have it now.
    pub(crate) fn hear(&mut self, said: &Said) -> bool {
        let to = said.group();
        let mut heard = false;
        for at in 0..self.groups.len() {
            let g = &self.groups[at];
            if to.is_some_and(|t| t != g.id) || g.replica.shared().is_none() {
                continue;
            }
            heard = to.is_some();
            match said {
                Said::Commit(m) => self.of(at, |r, node, host| r.receive_message(*m, node, host)),
                Said::Search(p) => self.groups[at].replica.receive_probe(p.clone()),
            }
            self.settle(at);
        }
        heard
    }
}

/// The parts of a transaction in other groups than the one that decides.
#[derive(Debug)]
pub(crate) struct Others {
    pub db: u64,
    /// Their names, and how many writes were posted to each.
    pub parts: Vec<(Branch, u64)>,
    /// Those whose last write did not go yet.
    pub held: Vec<Arc<Remote>>,
}

impl State {
    /// The question to `part` whether it prepares, if there is one to go, takes the part's last write
    /// along. Else that write is of no more use: the transaction is over.
    pub(crate) fn ask_along(&mut self, part: Arc<Remote>) {
        let to = part.branch().map(|(b, _)| b);
        let is_it = |said: &Said| matches!(said, Said::Commit(m) if Some(m.to) == to && matches!(m.say, Say::Prepare(_)));
        if let Some(at) = self.said.iter().position(|(_, s)| is_it(s))
            && let (_, Said::Commit(m)) = self.said.remove(at)
        {
            self.asked.push((part, m));
        }
    }
}

impl Store {
    /// Looks for a cycle of waits that `id` is in: an error if it is the victim, whom one of others
    /// is woken for.
    pub(crate) fn check_deadlock(&self, id: TxnId) -> Result<(), StoreError> {
        let mut s = self.lock();
        if s.stopped {
            return Err(StoreError::Stopped);
        }
        self.keep_time(&mut s);
        let g = &mut s.groups[self.at];
        self.all.clock.tell(&mut g.replica);
        if g.replica.engine().is_none() {
            return Err(StoreError::NotServing);
        }
        let found: Result<(), TxnError> = g.replica.check_deadlock(id);
        s.settle(self.at);
        s.carry();
        Ok(found?)
    }
}

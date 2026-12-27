//! Who is in a group, and who is to lead it.

use std::collections::BTreeSet;

use pscale_raft::{NodeId, Role};
use pscale_sim::LogDisk;

use super::Node;
use crate::host::{ConfigRequest, GroupId, Host, SubmitError};
use crate::seal::Ciphers;

impl<D: LogDisk, C: Ciphers> Node<D, C> {
    /// Starts changing `group`'s membership to `voters` and `learners` on this leader. The
    /// leader reads the config record first (its version may be another leader's), then
    /// CASes it before each of the change's entries (OQ-50).
    pub fn change_membership(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        voters: BTreeSet<NodeId>,
        learners: BTreeSet<NodeId>,
    ) -> Result<(), SubmitError> {
        let g = self.groups.get_mut(&group).ok_or(SubmitError::NoGroup)?;
        if g.raft.role() != Role::Leader {
            return Err(SubmitError::NotLeader(g.raft.leader()));
        }
        g.change = Some((voters, learners));
        host.config(ConfigRequest::Read { group });
        Ok(())
    }

    /// Asks a voter other than this leader to lead `group`: of those that answer the one with the most of the log. This one takes
    /// no proposal until that does or an election's time is over: then it goes on leading. Which node was
    /// asked; none if there is no other or this one doesn't lead.
    pub fn give_way(&mut self, host: &mut impl Host, group: GroupId) -> Option<NodeId> {
        let g = self.groups.get_mut(&group)?;
        let others = g.raft.membership().voters.iter().copied();
        let others = others.filter(|&id| id != g.raft.id());
        let to = others.max_by_key(|&id| (g.raft.answers(id), g.raft.matched(id)))?;
        g.raft.transfer_leader(to).ok()?;
        self.pump(host);
        Some(to)
    }
}

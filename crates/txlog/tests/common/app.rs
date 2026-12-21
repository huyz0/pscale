//! The hook by which a test runs its own application on each simulated node.

use pscale_raft::{Index, Term};
use pscale_sim::{SimDisk, SimTime};
use pscale_txlog::{Applied, Node};

use super::cluster::Out;
use super::keys::TestCiphers;

/// A node's application in place of the numbered-record client: it submits through the
/// node on the client's turn and gets the node's host events after each call. Its records
/// begin with a unique 8-byte id, which the oracle tracks like the client's.
pub trait App {
    /// The client's turn.
    fn client(&mut self, node: &mut Node<SimDisk, TestCiphers>, out: &mut Out, now: SimTime);
    /// `window` became entry (`term`, `index`).
    fn proposed(&mut self, window: u64, term: Term, index: Index);
    /// None of `window`'s records will commit, for `why`.
    fn dropped(&mut self, window: u64, why: pscale_txlog::Dropped);
    /// A committed record.
    fn apply(&mut self, a: &Applied<'_>);
    /// After each call, with every event of it passed.
    fn observe(&mut self, node: &Node<SimDisk, TestCiphers>);
    /// The ids of records acknowledged since the last call.
    fn take_acked(&mut self) -> Vec<u64>;
    /// The node restarted and applies its log again from the start.
    fn reboot(&mut self);
    /// For the test's own checks at the end.
    fn as_any(&self) -> &dyn std::any::Any;
}

//! What a node asks of its host in one call, kept until it returns.

use pscale_raft::{Index, NodeId as RaftId, Term};
use pscale_txlog::{Applied, Batch, ConfigRequest, Dropped, GroupId, Host, wire};

/// The host calls of one handler, carried out when it returns.
#[derive(Default)]
pub struct Out {
    pub sends: Vec<(RaftId, Batch)>,
    pub sync: bool,
    pub config: Vec<ConfigRequest>,
    pub applied: Vec<(Term, Index, u32, u64, u64)>,
    /// Each applied record's bytes, for an [`App`].
    pub data: Vec<Vec<u8>>,
    pub proposed: Vec<(u64, Term, Index)>,
    pub dropped: Vec<(u64, Dropped)>,
    pub faults: u64,
    pub reset: bool,
}

impl Host for Out {
    fn send(&mut self, to: RaftId, batch: Batch) {
        // As it goes over a wire.
        let (from, mut bytes) = (batch[0].msg.from, Vec::new());
        wire::encode(&batch, &mut bytes);
        assert_eq!(wire::decode(from, to, bytes.into()).as_ref(), Ok(&batch));
        self.sends.push((to, batch));
    }
    fn sync(&mut self) {
        self.sync = true;
    }
    fn reset(&mut self, _: GroupId) {
        self.reset = true;
    }
    fn apply(&mut self, a: Applied<'_>) {
        let id = u64::from_be_bytes(a.data[..8].try_into().expect("an id"));
        self.applied.push((a.term, a.index, a.ordinal, a.db, id));
        self.data.push(a.data.to_vec());
    }
    fn proposed(&mut self, _group: GroupId, window: u64, term: Term, index: Index) {
        self.proposed.push((window, term, index));
    }
    fn dropped(&mut self, _group: GroupId, window: u64, why: Dropped) {
        self.dropped.push((window, why));
    }
    fn config(&mut self, req: ConfigRequest) {
        self.config.push(req);
    }
    fn fault(&mut self, _group: GroupId, _index: Index, _err: pscale_txlog::SealError) {
        self.faults += 1;
    }
    // The plan's membership steps are asked again on the next leader.
    fn change_refused(&mut self, _group: GroupId, _why: pscale_raft::ProposeError) {}
    // No key is revoked in a simulated run.
    fn parked(&mut self, _group: GroupId, index: Index, db: u64) {
        panic!("parked {db} at {index}");
    }
}

//! A config record on a shelf, for nodes driven by hand.

use super::oracle::{Answer, ConfigStore};
use super::solo::{G, N, Rec};
use pscale_txlog::ConfigRequest;

/// Answers what `n` has asked of `store`.
pub fn serve(store: &mut ConfigStore, n: &mut N, h: &mut Rec) {
    for req in std::mem::take(&mut h.config) {
        match (store.answer(&req), req) {
            (Answer::Read(record, version), _) => n.config_read(h, G, record, version),
            (Answer::Cas(version), ConfigRequest::Cas { origin, .. }) => {
                n.cas_done(h, G, origin, version);
            }
            _ => unreachable!(),
        }
    }
}

pub fn store_of(voters: impl IntoIterator<Item = u64>) -> ConfigStore {
    ConfigStore {
        record: pscale_raft::ConfigRecord {
            voters: voters.into_iter().collect(),
            ..Default::default()
        },
        version: 1,
        ..Default::default()
    }
}

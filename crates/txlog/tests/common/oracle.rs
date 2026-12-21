//! The config store a run shares and the oracle every apply is checked against.

use std::collections::{BTreeMap, BTreeSet};

use pscale_blob::Version;
use pscale_raft::{ConfigRecord, Index, NodeId as RaftId, Term};
use pscale_txlog::ConfigRequest;

/// The store's version `v` as the object store names it.
pub fn ver(v: u64) -> Version {
    Version::new(&v.to_string())
}

/// The group's config record on the object store, with its version.
#[derive(Debug, Default)]
pub struct ConfigStore {
    pub record: ConfigRecord,
    pub version: u64,
    pub gets: u64,
    pub puts: u64,
    /// Conditional PUTs a recoverer asked for.
    pub recoverer_puts: u64,
}

impl ConfigStore {
    pub fn answer(&mut self, req: &ConfigRequest) -> Answer {
        match req {
            ConfigRequest::Read { .. } => {
                self.gets += 1;
                Answer::Read(self.record.clone(), ver(self.version))
            }
            ConfigRequest::Cas {
                expected,
                record,
                origin,
                ..
            } => {
                self.puts += 1;
                if *origin == pscale_txlog::CasOrigin::Recoverer {
                    self.recoverer_puts += 1;
                }
                if *expected == Some(ver(self.version)) {
                    self.version += 1;
                    self.record = record.clone();
                    Answer::Cas(Some(ver(self.version)))
                } else {
                    Answer::Cas(None)
                }
            }
        }
    }
}

/// The config store's answer to one request.
pub enum Answer {
    Read(ConfigRecord, Version),
    Cas(Option<Version>),
}

/// What every node saw, checked on each apply and at the end.
#[derive(Debug, Default)]
pub struct Oracle {
    /// Per index, the entry's term and its records' ids, as first applied anywhere.
    pub log: BTreeMap<Index, (Term, Vec<u64>)>,
    /// Per node, the indexes it applied, in order.
    pub applied: BTreeMap<RaftId, Vec<Index>>,
    /// Records acknowledged to their client: applied by the node that proposed them, in the
    /// term it proposed them.
    pub acked: BTreeSet<u64>,
    /// Every record id ever submitted and taken.
    pub submitted: u64,
}

impl Oracle {
    pub fn record(&mut self, node: RaftId, index: Index, term: Term, id: u64, ordinal: u32) {
        let entry = self.log.entry(index).or_insert_with(|| (term, Vec::new()));
        assert_eq!(
            entry.0, term,
            "AckedAgree: node {node} applied index {index} from term {term}, another from {}",
            entry.0
        );
        let o = ordinal as usize;
        if o < entry.1.len() {
            assert_eq!(
                entry.1[o], id,
                "AckedAgree: record {o} of index {index} differs"
            );
        } else {
            assert_eq!(o, entry.1.len(), "records apply in order");
            entry.1.push(id);
        }
        let seen = self.applied.entry(node).or_default();
        if seen.last() != Some(&index) {
            assert!(
                seen.last().is_none_or(|&l| l < index),
                "node {node} applied {index} after {:?}",
                seen.last()
            );
            seen.push(index);
        }
    }
}

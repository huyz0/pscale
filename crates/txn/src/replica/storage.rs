//! The storage path's records on the group's log (decision OQ-58): applying them on every node,
//! and what a leader's [`pscale_fold::Host`] asks of its replica.

use std::sync::Arc;

use pscale_bucket::{Fence, Fold, Frozen, View as Files};
use pscale_clock::Timestamp;
use pscale_fold::{Installed, Logged, Record, Tenure, Work};
use pscale_raft::{Index, Term};
use pscale_sim::LogDisk;
use pscale_txlog::{Applied, Ciphers, GroupId, Host, Node};

use super::{Deferring, Replica};
use crate::{RecordError, TxnId};

/// The database the records are sealed for: no user's, and applied before every commit of the
/// same entry.
pub(super) const DB: u64 = 0;

/// The epoch of every bucket until buckets move between groups (OQ-2).
const EPOCH: u64 = 1;

impl Replica {
    /// The node's host event: the next entry, of `term`, at `index`.
    pub fn entry(&mut self, group: GroupId, term: Term, index: Index) {
        if group != self.group {
            return;
        }
        self.engine.log_from(index);
        if term <= self.log_term {
            return;
        }
        self.log_term = term;
        self.engine.log_term(term);
        if let Some(t) = self.tenure.take_if(|t| t.fence().term < term) {
            t.end();
        }
    }

    /// This node leads in `term`, or no longer leads.
    pub(super) fn lead(&mut self, term: Option<Term>) {
        if let Some(t) = self.tenure.take() {
            t.end();
        }
        // Another leader may have replaced them since.
        self.engine.forget_files();
        self.tenure = term.map(|term| Tenure::new(Fence { epoch: EPOCH, term }));
    }

    pub(super) fn apply_record(&mut self, a: &Applied<'_>) -> Result<(), RecordError> {
        let record = Record::decode(a.data).ok_or(RecordError::Malformed)?;
        if !self.engine.stored() {
            // What was folded is not in the log any more.
            return Err(RecordError::NoFiles);
        }
        match record {
            Record::Freeze { bucket, base } => self.engine.freeze(bucket, a.index, a.term, base),
            Record::Compact {
                bucket,
                base,
                outputs,
            } => self.engine.compact(bucket, a.index, a.term, base, outputs),
            Record::Installed(i) => {
                self.needed_from = self.needed_from.max(i.purge);
                self.engine.installed(&i, a.index);
            }
        }
        Ok(())
    }

    /// This node's leadership, while it serves: what a [`pscale_fold::Folder`] is made for.
    pub fn tenure(&self) -> Option<&Tenure> {
        self.tenure.as_ref().filter(|_| self.serves())
    }

    fn holds(&self, tenure: &Tenure) -> bool {
        let mine = self.tenure().is_some_and(|t| t.fence() == tenure.fence());
        mine && !tenure.is_over()
    }

    /// Whether this leader has work on `bucket`'s files: [`pscale_fold::maintain()`] is to be
    /// called. An idle bucket has none.
    pub fn wants_folder(&self, bucket: u64) -> bool {
        self.serves() && self.engine.wants_folder(bucket)
    }

    /// [`pscale_fold::Host::due`].
    pub fn fold_due(&self, bucket: u64) -> bool {
        self.serves() && self.engine.fold_due(bucket)
    }

    /// [`pscale_fold::Host::work`]; none if the bucket is not the group's.
    pub fn fold_work(&mut self, bucket: u64) -> Option<Work> {
        self.engine.fold_work(bucket)
    }

    /// Reads of `bucket` go below memory to `files`, which the folder of `tenure` loaded or
    /// wrote. Files of an earlier leadership are refused: a later leader may have replaced them.
    pub fn show(&mut self, tenure: &Tenure, bucket: u64, files: Option<Arc<Files>>) {
        if self.holds(tenure) {
            self.engine.show(bucket, files);
            self.engine.trim(true);
        }
    }

    /// The same with the files as this leadership found them, unless it knows newer ones.
    pub fn show_first(&mut self, tenure: &Tenure, bucket: u64, files: Option<Arc<Files>>) {
        if self.engine.files_unknown(bucket) {
            self.show(tenure, bucket, files);
        }
    }

    /// The newest freeze of `bucket` an applied install record covers; 0 before the first.
    pub fn folded(&self, bucket: u64) -> Index {
        self.engine.folded(bucket)
    }

    /// What the log says of `bucket`'s folds, to load its files with.
    pub fn known(&self, bucket: u64) -> Logged {
        self.engine.known(bucket)
    }

    /// [`crate::Engine::take_gone`], leader or follower.
    pub fn take_gone(&mut self) -> Vec<Arc<Frozen>> {
        self.engine.take_gone()
    }

    /// The time by the group's clock: a timestamp above every one issued or applied.
    pub fn now(&mut self) -> Timestamp {
        self.engine.tick()
    }

    /// The buckets of the group, in key order.
    pub fn buckets(&self) -> impl Iterator<Item = u64> + '_ {
        self.engine.buckets()
    }

    /// Submits `record` to the log in the term of `tenure`; its outcome is told under the id
    /// returned, like a commit's. None if the tenure is over or the log refused it.
    pub fn log_record<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        tenure: &Tenure,
        record: &Record,
        node: &mut Node<D, C>,
        host: &mut H,
    ) -> Option<TxnId> {
        if !self.holds(tenure) || node.raft(self.group)?.term() != tenure.fence().term {
            return None;
        }
        self.scratch.clear();
        record.encode(&mut self.scratch);
        self.submit_record(node, host)
    }

    /// Submits the record in `scratch`, of database 0.
    pub(super) fn submit_record<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        node: &mut Node<D, C>,
        host: &mut H,
    ) -> Option<TxnId> {
        let mut host = Deferring {
            inner: host,
            events: Vec::new(),
        };
        let at = node.submit(&mut host, self.group, DB, &self.scratch);
        let events = host.events;
        let id = at.ok().map(|(window, ordinal)| {
            let id = self.engine.fresh_id();
            self.records.insert(id);
            self.enlist(window, ordinal, id);
            id
        });
        self.replay_events(events);
        // Its window may be dropped already: then it was refused, and nobody is to hear of `id`.
        let kept = id.filter(|id| self.records.contains(id));
        if kept.is_none() {
            self.failed.retain(|(f, _)| Some(*f) != id);
        }
        kept
    }

    /// Submits `bucket`'s install record ([`pscale_fold::Host::installed`]) with what only the
    /// leader knows: the clock's floor and how far the log may go.
    #[expect(clippy::too_many_arguments, reason = "the record's fields")]
    pub fn log_installed<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        tenure: &Tenure,
        bucket: u64,
        freeze_index: Index,
        folds: Vec<Fold>,
        settled: Index,
        node: &mut Node<D, C>,
        host: &mut H,
    ) -> Option<TxnId> {
        let record = Record::Installed(Installed {
            bucket,
            freeze_index,
            folds,
            floor: self.engine.floor(),
            settled,
            needs: self.engine.needs_after(bucket, freeze_index),
            purge: self.purge_point(node)?,
        });
        self.log_record(tenure, &record, node, host)
    }

    /// The first index some bucket or member still needs. A member behind it could not be
    /// brought up again: no node is rebuilt from the object store yet.
    fn purge_point<D: LogDisk, C: Ciphers>(&self, node: &Node<D, C>) -> Option<Index> {
        let raft = node.raft(self.group)?;
        let members = raft.membership().nodes().into_iter();
        let held = members.map(|id| raft.matched(id).unwrap_or(0) + 1).min()?;
        Some(held.min(self.engine.log_needed_from()))
    }

    /// Drops the log below what an applied install record says is needed. The runtime calls it
    /// after [`Replica::observe`].
    pub fn purge<D: LogDisk, C: Ciphers, H: Host>(&mut self, node: &mut Node<D, C>, host: &mut H) {
        let first = node.raft(self.group).map_or(0, |r| r.first_index());
        let (group, below) = (self.group, self.needed_from);
        if first < below {
            node.purge(&mut self.host(host), group, below - 1);
        }
    }
}

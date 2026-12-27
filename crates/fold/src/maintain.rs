//! One round of a leader's work on a bucket: freeze, fold, compact, tell the group, delete.

use std::sync::Arc;

use pscale_bucket::manifest::MAX_FOLDS;
use pscale_bucket::{Fold, Frozen, View};
use pscale_clock::Timestamp;
use pscale_sst::zone::ZoneExtractor;

use crate::error::FoldError;
use crate::folder::Folder;
use crate::indexes::Rows;
use crate::ledger::{Claim, Logged};
use crate::record::Record;
use crate::tenure::Tenure;

/// What the leader's engine holds of the bucket at one moment.
#[derive(Clone, Debug)]
pub struct Work {
    /// The frozen parts, oldest first.
    pub frozen: Vec<Arc<Frozen>>,
    /// The bucket's unsettled records, oldest first ([`crate::Ledger::claims`]).
    pub claims: Vec<Claim>,
    /// The newest freeze an applied install record covers ([`crate::Ledger::folded`]).
    pub folded: u64,
    /// What the bucket's manifest is held against: every claim, also those the folder is not to
    /// settle yet ([`crate::Ledger::known`]).
    pub known: Logged,
    /// The oldest snapshot open.
    pub oldest: Option<Timestamp>,
    /// The time.
    pub now: Timestamp,
}

/// The node a bucket is maintained on: its engine and its log. Calls are short; a host with a
/// lock takes it inside each.
///
/// What the safety of the files rests on, and only the host can do:
///
/// - It keeps one [`Folder`] a bucket for a whole tenure, and one [`crate::Held`] a bucket across
///   tenures. It ends the [`crate::Tenure`] no later than it applies an entry of a later term.
/// - It tells its [`crate::Ledger`] each entry's term before what the entry holds, its own first
///   entry as leader included.
/// - It drops a frozen part oldest first, once an applied install record or the view shown last
///   covers it: while it leads, only the view counts, and no snapshot older than the part's newest
///   commit may be open. A leader opens no snapshot below its newest applied commit.
/// - After a restart in the middle of a frozen part's commits (the log is kept from where the
///   group, not the bucket, needs it), that part is one the files hold already: it is never
///   folded, and its content is not compared with an install record's digest.
pub trait Host {
    /// Whether the bucket's memory is due to be frozen, by size or age. Never while its active
    /// part is empty: an idle bucket makes no request.
    fn due(&self) -> bool;

    /// The bucket now. [`Work::oldest`] counts every open snapshot, a READ ONLY one's too.
    fn work(&self) -> Work;

    /// 128 random bits.
    fn random(&self) -> u128;

    /// Logs `record` in the term of `tenure` and waits until this node applied it. Fails if the
    /// tenure ended first, or the node leads another term by now.
    fn log(
        &self,
        tenure: &Tenure,
        record: Record,
    ) -> impl Future<Output = Result<(), FoldError>> + Send;

    /// Logs an [`crate::Installed`]: the files hold every freeze up to `freeze_index` by way of
    /// `folds`, and the records up to `settled` are settled. The host adds `floor`, the newest
    /// commit timestamp it applied, and `purge`: the lowest of every bucket's
    /// [`crate::Ledger::holds`], the newest install record applied and what every voter and
    /// learner holds of the log. Waits like [`Host::log`].
    fn installed(
        &self,
        tenure: &Tenure,
        freeze_index: u64,
        folds: Vec<Fold>,
        settled: u64,
    ) -> impl Future<Output = Result<(), FoldError>> + Send;

    /// Reads go to `view`, which the folder of `tenure` made, from now on; nothing changes if the
    /// tenure is over.
    fn show(&self, tenure: &Tenure, view: Option<Arc<View>>);

    /// This node's files do not pass their check while no other node's are known to fail: another one leads
    /// the group if it can, and the tenure ends. Nothing has to come of it, and it may be asked again.
    fn give_way(&self, _tenure: &Tenure) {}

    /// The bucket's rows, for its search indexes, if it can have some.
    fn rows(&self) -> Option<Arc<dyn Rows>> {
        None
    }
}

/// What a round of [`maintain()`] left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Round {
    /// When to call again though nothing was committed: an object waits to be deleted, a
    /// compaction that failed to be tried again, or dead rows to be worth one.
    pub next: Option<Timestamp>,
    /// It did work on the search indexes, and there may be more: to be called again once other buckets
    /// had their turn.
    pub more: bool,
}

/// Does what the bucket needs now, and returns once nothing is left but work on search indexes, of
/// which it does one piece: others' rows are not to wait for all of a build. A bucket with no commit
/// since its last fold makes no request.
///
/// After an error the caller calls again, later each time it fails: what was done stays done, and
/// is reported to the group first.
pub async fn maintain<H: Host, Z: ZoneExtractor + Clone>(
    host: &H,
    folder: &mut Folder<Z>,
) -> Result<Round, FoldError> {
    let done = round(host, folder).await;
    if matches!(done, Err(FoldError::Refused { .. })) && folder.gives_way() {
        host.give_way(folder.tenure());
    }
    done
}

async fn round<H: Host, Z: ZoneExtractor + Clone>(
    host: &H,
    folder: &mut Folder<Z>,
) -> Result<Round, FoldError> {
    if !folder.loaded() {
        folder.expect(host.work().known);
        let view = folder.load(0).await?;
        host.show(folder.tenure(), view);
    }
    // What an earlier round or leader did or left half-done.
    report(host, folder).await?;
    fold(host, folder).await?;
    compact(host, folder).await?;
    let more = index(host, folder).await?;
    let w = host.work();
    folder.expect(w.known.clone());
    let next = folder.sweep(w.now).await?;
    let next = [
        next,
        folder.retry(w.oldest, w.now),
        folder.next_dead(w.oldest, w.now),
        folder.next_job(),
    ];
    Ok(Round {
        next: next.into_iter().flatten().min(),
        more,
    })
}

/// Freezes the bucket's memory if it is due, and folds each frozen part.
async fn fold<H: Host, Z: ZoneExtractor + Clone>(
    host: &H,
    folder: &mut Folder<Z>,
) -> Result<(), FoldError> {
    let bucket = folder.bucket();
    if host.due() {
        let base = host.random();
        host.log(folder.tenure(), Record::Freeze { bucket, base })
            .await?;
    }
    loop {
        let w = host.work();
        let Some(part) = w.frozen.iter().find(|f| f.index() > folder.freeze_index()) else {
            break;
        };
        if folder.unreported(w.folded) >= MAX_FOLDS {
            report(host, folder).await?;
            continue;
        }
        let base = w.claims.iter().find(|c| c.index == part.index());
        let base = base.ok_or(FoldError::Unclaimed)?.base;
        let over = over(&w, part.index());
        folder.expect(w.known.clone());
        folder.fold(part, base, &over, w.folded, w.now).await?;
        host.show(folder.tenure(), folder.view().cloned());
    }
    // Before compacting, which may fail: the group drops its memory and its log on this.
    report(host, folder).await
}

async fn compact<H: Host, Z: ZoneExtractor + Clone>(
    host: &H,
    folder: &mut Folder<Z>,
) -> Result<(), FoldError> {
    let bucket = folder.bucket();
    loop {
        let w = host.work();
        let Some(planned) = folder.compaction(w.oldest, w.now) else {
            return Ok(());
        };
        let base = host.random();
        let outputs = planned.outputs;
        let record = Record::Compact {
            bucket,
            base,
            outputs,
        };
        host.log(folder.tenure(), record).await?;
        let w = host.work();
        let over = over(&w, folder.freeze_index());
        folder.expect(w.known.clone());
        folder.compact(&planned, base, &over, w.now).await?;
        host.show(folder.tenure(), folder.view().cloned());
        report(host, folder).await?;
    }
}

/// Does the next piece of work on the search indexes. False if there was none, or it came to nothing:
/// the packs it was to write are settled with the claims.
async fn index<H: Host, Z: ZoneExtractor + Clone>(
    host: &H,
    folder: &mut Folder<Z>,
) -> Result<bool, FoldError> {
    let bucket = folder.bucket();
    let w = host.work();
    let Some((job, outputs)) = folder.job(w.oldest, w.now, host.rows().as_ref()) else {
        return Ok(false);
    };
    let base = host.random();
    if outputs > 0 {
        let record = Record::Compact {
            bucket,
            base,
            outputs,
        };
        host.log(folder.tenure(), record).await?;
    }
    let Some(done) = folder.work(job, outputs, base, w.now).await else {
        report(host, folder).await?;
        return Ok(false);
    };
    if done.snapshot {
        // Says nothing new but the newest timestamp there is.
        let index = folder.freeze_index();
        let tenure = folder.tenure();
        host.installed(tenure, index, Vec::new(), 0).await?;
    }
    let w = host.work();
    let over = over(&w, folder.freeze_index());
    folder.expect(w.known.clone());
    let applied = folder.install(done, &over, w.now).await?;
    host.show(folder.tenure(), folder.view().cloned());
    report(host, folder).await?;
    Ok(applied)
}

/// Settles the claims whose jobs are over, and tells the group what the files hold, if it does
/// not know. No request and no record if there is nothing new.
async fn report<H: Host, Z: ZoneExtractor + Clone>(
    host: &H,
    folder: &mut Folder<Z>,
) -> Result<(), FoldError> {
    let w = host.work();
    let done = over(&w, folder.freeze_index());
    if folder.freeze_index() <= w.folded && done.is_empty() {
        return Ok(());
    }
    folder.expect(w.known.clone());
    folder.settle(&done, w.now).await?;
    host.show(folder.tenure(), folder.view().cloned());
    let folds = folder.manifest().map_or_else(Vec::new, |m| {
        let new = m.folds.iter().filter(|f| f.freeze_index > w.folded);
        new.copied().collect()
    });
    let settled = done.last().map_or(0, |c| c.index);
    host.installed(folder.tenure(), folder.freeze_index(), folds, settled)
        .await
}

/// The claims whose job is over once the freezes up to `folded` are in the files: all but the
/// freezes still to be folded, and what was logged after one, so that the last one settled says
/// that all before it are.
fn over(w: &Work, folded: u64) -> Vec<Claim> {
    let next = w.frozen.iter().map(|f| f.index()).find(|&i| i > folded);
    let done = |c: &&Claim| next.is_none_or(|n| c.index < n);
    w.claims.iter().take_while(done).cloned().collect()
}

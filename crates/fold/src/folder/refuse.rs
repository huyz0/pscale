//! What follows when a file does not pass its check (decision OQ-121). It is not installed, whatever happens
//! here, so no row rests on this: it decides who tries again, and how. A node whose files keep failing
//! gives the lead to another, once; where another's fail as well the fault is not the node's, and going
//! from one to the next would only take all of them out of work.

use std::time::Duration;

use pscale_bucket::manifest::Work;
use pscale_clock::Timestamp;
use pscale_sst::zone::ZoneExtractor;
use pscale_sst::{Error, codec::Codec};

use super::{Folder, later};
use crate::error::FoldError;
use crate::ledger::Claim;

/// So many in a row, and the node gives the lead away, if none has done so over the same work.
const HAND_OVER: u32 = 3;
/// So many, and nobody took it.
const ALONE: u32 = 6;

/// How long files are written plain, once those for a kind of work fail on every node, until one is written
/// as ever again. Longer than any wait between two tries, so that most of them are plain.
const PLAIN_FOR: Duration = Duration::from_secs(6 * 3600);
/// So many times the bytes it reads a plain merge may write, over twice that at the end.
pub(super) const GROWS: u64 = 32;

/// When files for folds and for merges are next written as ever, though they failed on every node.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Plain {
    fold: Timestamp,
    merge: Timestamp,
}

impl Plain {
    fn of(&mut self, work: Work) -> &mut Timestamp {
        match work {
            Work::Fold => &mut self.fold,
            Work::Merge => &mut self.merge,
        }
    }
}

/// Whether a file, or what was decoded to make it, is not what it must be. A wrong checksum of what the
/// store gave is not one of these: those bytes are damaged for every node.
fn is_damage(e: &Error) -> bool {
    use Error::{Corrupt, Crypto, OutOfOrder, TooLarge, Unsound};
    matches!(
        e,
        Unsound(_) | Corrupt(_) | TooLarge(_) | Crypto | OutOfOrder
    )
}

impl<Z: ZoneExtractor + Clone> Folder<Z> {
    /// `why` as it is to be told, of a file that was written `plain` or not. If it is over what a file holds,
    /// that is noted in the manifest, for whoever leads next, and `claims` are settled: one manifest write,
    /// and none if there is no claim and all is known already.
    pub(super) async fn refused(
        &mut self,
        work: Work,
        plain: bool,
        why: Error,
        claims: &[Claim],
        now: Timestamp,
    ) -> FoldError {
        if !is_damage(&why) {
            return why.into();
        }
        if !plain {
            *self.plain.of(work) = later(now, PLAIN_FOR);
        }
        let (node, mut times) = (self.manifests.writer(), self.refusals(work).0);
        if claims.is_empty() && self.is_hopeless(work) {
            return FoldError::Refused { work, times, why };
        }
        let noted = self.edit(claims, now, |m| {
            times = m.refuse(work, node);
            Ok(())
        });
        // Not noted: the next one is, and counts from there.
        let _ = noted.await;
        FoldError::Refused { work, times, why }
    }

    /// How often in a row this node's files for `work` did not pass, and whether another node's did not.
    fn refusals(&self, work: Work) -> (u32, bool) {
        let me = self.manifests.writer();
        let all = self.manifest().map_or(&[][..], |m| &m.refused);
        let of = all.iter().filter(|r| r.work == work);
        of.fold((0, false), |(times, other), r| match r.node == me {
            true => (r.times, other),
            false => (times, true),
        })
    }

    /// Whether files for `work` fail whoever writes them: nobody is to wait for it any more, and it is
    /// tried with as little of what may be at fault as there can be ([`Folder::writes_plain`]).
    pub(super) fn is_hopeless(&self, work: Work) -> bool {
        let (times, other) = self.refusals(work);
        times >= ALONE || times > 0 && other
    }

    /// Whether a file for `work` is written plain now. What passes that way says nothing of the fault: only a
    /// file written as ever ends it, and one is tried from time to time.
    pub(super) fn writes_plain(&self, work: Work, now: Timestamp) -> bool {
        let until = *self.plain.clone().of(work);
        self.is_hopeless(work) && now < until
    }

    /// Whether another node should lead: this one's files keep failing, and no other's are known to.
    pub fn gives_way(&self) -> bool {
        [Work::Fold, Work::Merge].into_iter().any(|work| {
            let (times, other) = self.refusals(work);
            (HAND_OVER..ALONE).contains(&times) && !other
        })
    }
}

/// How to write where neither the codec nor the head tables are to be trusted.
pub(super) fn plain(o: &mut pscale_sst::WriterOptions) {
    (o.codec, o.head_tables) = (Codec::None, false);
}

//! Stretches of keys without a live row (decision OQ-110): noted by scans that walked over them, and gone
//! around by later ones.

use std::ops::Bound;

use pscale_bucket::Passed;
use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

use super::scan::bounds;
use super::{Engine, View};
use crate::TxnId;

/// The most entries of memory looked at to note one stretch: whoever does it holds the engine.
const LOOKED_AT: usize = 16 << 10;

impl Engine {
    /// The first stretch of `range` that `view` finds no row in: none is known, as nearly always, or `id`
    /// wrote there itself.
    #[inline]
    pub(super) fn gone_in(&self, id: TxnId, view: View, range: &KeyRange) -> Option<KeyRange> {
        let (start, end) = bounds(range);
        self.gone_between(id, view, start, end)
    }

    /// The same for the range between two bounds.
    #[inline]
    pub(super) fn gone_between(
        &self,
        id: TxnId,
        view: View,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Option<KeyRange> {
        let [bucket] = self.data.over(start, end) else {
            return None;
        };
        if bucket.gone.is_empty() {
            return None;
        }
        let after = |k: &[u8]| [k, &[0]].concat();
        let range = KeyRange {
            start: match start {
                Bound::Included(k) => k.to_vec(),
                Bound::Excluded(k) => after(k),
                Bound::Unbounded => Vec::new(),
            },
            end: match end {
                Bound::Included(k) => Some(after(k)),
                Bound::Excluded(k) => Some(k.to_vec()),
                Bound::Unbounded => None,
            },
        };
        let own = &self.txns[&id].writes;
        bucket.gone.first_in(&range, view.ts, |gone| {
            let (start, end) = bounds(gone);
            own.range(start, end, view.mark).next().is_none()
        })
    }

    /// Notes for later scans that one of `id` found no row in a range as `view` sees it. Nothing is noted
    /// if `id` wrote there, or if this leader can't tell what was committed there since.
    pub fn note_gone(&mut self, id: TxnId, view: View, (mut range, passed): Passed) {
        let Some(txn) = self.txns.get_mut(&id) else {
            return;
        };
        txn.writes.put_in_order();
        let (start, end) = bounds(&range);
        let own = txn.writes.range(start, end, usize::MAX).next().is_some();
        if own || view.ts == Timestamp::MAX || !self.data.is_one(start, end) {
            return;
        }
        let bucket = self.data.of_mut(&range.start);
        let folded = bucket.files().map_or(0, |f| f.manifest().folded_through);
        // Of what was committed since the view, memory has all but what the files took already.
        if bucket.is_unknown() || bucket.parked.is_some() || view.ts.as_u64() < folded {
            return;
        }
        let mut from = view.ts;
        if bucket.parts.newest() > view.ts {
            let (mut at, mut looked) = (range.start.clone(), 0);
            // What is known to have no row needs no second look, so each time it goes further.
            while range.end.as_ref().is_none_or(|end| at < *end) {
                let known = bucket.gone.next_after(&at);
                let known = known.filter(|k| range.end.as_ref().is_none_or(|e| k.start < *e));
                let gap = KeyRange {
                    start: at,
                    end: known
                        .as_ref()
                        .map_or(range.end.clone(), |k| Some(k.start.clone())),
                };
                let (start, end) = bounds(&gap);
                let mut until = None;
                if !gap.is_empty() {
                    for e in bucket.parts.scan_versions(start, end, Timestamp::MAX) {
                        let live = e.visible.is_some_and(|v| v.value.is_some());
                        if live || looked == LOOKED_AT {
                            until = Some(e.key.to_vec());
                            break;
                        }
                        from = from.max(e.newest);
                        looked += 1;
                    }
                }
                if until.is_some() {
                    range.end = until;
                    break;
                }
                // Its timestamp counts too once the two are one.
                let Some(stretch) = known else {
                    break;
                };
                at = stretch.end.expect("they have one");
            }
        }
        bucket.gone.note(range, from, passed);
    }
}

#[cfg(test)]
mod tests;

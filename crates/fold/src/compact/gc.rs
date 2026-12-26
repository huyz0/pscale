//! The GC rules of decision OQ-54, one version at a time in merge order (key ascending, then
//! timestamp descending), as `model/Compaction.tla`'s `Gc` states them:
//!
//! - a version is kept only while the oldest version or range tombstone of its key newer than
//!   it is above the horizon (or none is): only then can a snapshot at or above the horizon see
//!   it;
//! - a delete at or below the horizon goes only in a bottom job, and so does a range tombstone;
//! - a version under a manifest drop is hidden at every snapshot, so it goes too;
//! - what a mark ends ([`pscale_sst::over`]) is shadowed at the mark's own timestamp, and the mark
//!   goes as a delete does, but only from a job whose range has all of its rows.

use pscale_sst::entry::{EntryRef, KeyRange, Kind, RangeTombstone, cmp_key};
use pscale_sst::over;
use pscale_sst::reader::successor;
use std::cmp::Ordering;

/// The range tombstones that cover the key the merge is on, kept as the merge walks keys up.
#[derive(Debug, Default)]
pub(crate) struct Tombs {
    list: Vec<RangeTombstone>,
    next: usize,
    active: Vec<usize>,
}

impl Tombs {
    pub(crate) fn new(mut list: Vec<RangeTombstone>) -> Self {
        list.sort();
        list.dedup();
        Tombs {
            list,
            next: 0,
            active: Vec::new(),
        }
    }

    /// Moves to `key`, at or after every key given before.
    fn at(&mut self, key: &[u8]) {
        while self.next < self.list.len() && self.list[self.next].start.as_slice() <= key {
            self.active.push(self.next);
            self.next += 1;
        }
        let list = &self.list;
        self.active.retain(|&i| key < list[i].end.as_slice());
    }

    /// The oldest timestamp above `ts` of a tombstone covering the current key, or `u64::MAX`.
    fn shadow_above(&self, ts: u64) -> u64 {
        self.active
            .iter()
            .map(|&i| self.list[i].ts)
            .filter(|&t| t > ts)
            .min()
            .unwrap_or(u64::MAX)
    }

    /// Every tombstone given.
    pub(crate) fn all(&self) -> &[RangeTombstone] {
        &self.list
    }
}

/// What the filter decided about one version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Written to the output.
    Keep,
    /// The same key and timestamp as the version before it (from another input): written once.
    Duplicate,
    /// A newer version or tombstone at or below the horizon hides it from every snapshot.
    Shadowed,
    /// A delete or a mark at or below the horizon in a bottom job: nothing older is left for it to hide.
    Delete,
    /// Under a manifest drop.
    Dropped,
}

/// The filter's state: the key it is on and the timestamp of that key's last version.
#[derive(Debug)]
pub(crate) struct Gc {
    horizon: u64,
    bottom: bool,
    /// The end of the job's range.
    end: Option<Vec<u8>>,
    tombs: Tombs,
    drops: Vec<(KeyRange, u64)>,
    /// The last mark at or below the horizon.
    over: Option<over::Last>,
    key: Vec<u8>,
    prev: Option<u64>,
    started: bool,
}

impl Gc {
    /// A filter at `horizon`; `bottom` when the job's inputs are every SST touching its range, which
    /// goes up to `end`; `drops` are the manifest's drops as (range, ts).
    pub(crate) fn new(
        horizon: u64,
        (bottom, end): (bool, Option<Vec<u8>>),
        tombs: Tombs,
        drops: Vec<(KeyRange, u64)>,
    ) -> Self {
        Gc {
            horizon,
            bottom,
            end,
            tombs,
            drops,
            over: None,
            key: Vec::with_capacity(64),
            prev: None,
            started: false,
        }
    }

    /// Judges the next version in merge order.
    pub(crate) fn judge(&mut self, e: &EntryRef<'_>) -> Verdict {
        if !self.started || cmp_key(e.key, &self.key) != Ordering::Equal {
            self.started = true;
            self.key.clear();
            self.key.extend_from_slice(e.key);
            self.prev = None;
            self.tombs.at(e.key);
        } else if self.prev == Some(e.ts) {
            return Verdict::Duplicate;
        }
        let shadow = self
            .prev
            .unwrap_or(u64::MAX)
            .min(self.tombs.shadow_above(e.ts));
        self.prev = Some(e.ts);
        if self
            .drops
            .iter()
            .any(|(r, t)| e.ts < *t && r.contains(e.key))
        {
            Verdict::Dropped
        } else if shadow <= self.horizon || self.over.is_some_and(|o| o.ends(e)) {
            Verdict::Shadowed
        } else if e.ts <= self.horizon && over::rows(e).is_some() {
            self.over = Some(over::Last::of(e));
            match self.bottom && self.covers(e.key) {
                true => Verdict::Delete,
                false => Verdict::Keep,
            }
        } else if self.bottom && e.kind == Kind::Delete && e.ts <= self.horizon {
            Verdict::Delete
        } else {
            Verdict::Keep
        }
    }

    /// Whether every key that begins with `prefix`, the current one, is in the job's range.
    fn covers(&self, prefix: &[u8]) -> bool {
        match (&self.end, successor(prefix)) {
            (None, _) => true,
            (Some(end), Some(next)) => *end >= next,
            (Some(_), None) => false,
        }
    }

    /// True when a range tombstone stays in the output: always above the bottom, and at the
    /// bottom only above the horizon.
    pub(crate) fn keeps_tombstone(&self, t: &RangeTombstone) -> bool {
        !(self.bottom && t.ts <= self.horizon)
    }

    /// The tombstones the filter was given.
    pub(crate) fn tombstones(&self) -> &[RangeTombstone] {
        self.tombs.all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(key: &'static [u8], ts: u64) -> EntryRef<'static> {
        EntryRef {
            key,
            ts,
            kind: Kind::Put,
            value: b"v",
        }
    }

    fn del(key: &'static [u8], ts: u64) -> EntryRef<'static> {
        EntryRef {
            key,
            ts,
            kind: Kind::Delete,
            value: b"",
        }
    }

    fn tomb(start: &[u8], end: &[u8], ts: u64) -> RangeTombstone {
        RangeTombstone {
            start: start.to_vec(),
            end: end.to_vec(),
            ts,
        }
    }

    fn run(gc: &mut Gc, es: &[EntryRef<'_>]) -> Vec<Verdict> {
        es.iter().map(|e| gc.judge(e)).collect()
    }

    use Verdict::*;

    #[test]
    fn the_newest_at_or_below_the_horizon_is_kept_and_older_ones_go() {
        let mut gc = Gc::new(5, (false, None), Tombs::default(), vec![]);
        let es = [
            put(b"a", 9),
            put(b"a", 5),
            put(b"a", 3),
            put(b"a", 1),
            put(b"b", 2),
        ];
        assert_eq!(run(&mut gc, &es), [Keep, Keep, Shadowed, Shadowed, Keep]);
        let mut gc = Gc::new(4, (false, None), Tombs::default(), vec![]);
        // a@3 is visible at snapshot 4: a@5 is above the horizon.
        assert_eq!(run(&mut gc, &es[..4]), [Keep, Keep, Keep, Shadowed]);
    }

    #[test]
    fn deletes_go_only_at_the_bottom_and_only_at_or_below_the_horizon() {
        let es = [del(b"a", 5), put(b"a", 3), del(b"b", 7), put(b"b", 2)];
        let mut gc = Gc::new(5, (false, None), Tombs::default(), vec![]);
        assert_eq!(run(&mut gc, &es), [Keep, Shadowed, Keep, Keep]);
        let mut gc = Gc::new(5, (true, None), Tombs::default(), vec![]);
        assert_eq!(run(&mut gc, &es), [Delete, Shadowed, Keep, Keep]);
        let mut gc = Gc::new(7, (true, None), Tombs::default(), vec![]);
        assert_eq!(run(&mut gc, &es), [Delete, Shadowed, Delete, Shadowed]);
    }

    #[test]
    fn range_tombstones_shadow_what_they_cover_and_stay_above_the_bottom() {
        let t = Tombs::new(vec![tomb(b"b", b"d", 6), tomb(b"c", b"e", 9)]);
        let mut gc = Gc::new(7, (false, None), t, vec![]);
        let es = [
            put(b"a", 1),
            put(b"b", 8),
            put(b"b", 5),
            put(b"c", 4),
            put(b"d", 8),
            put(b"e", 1),
        ];
        // b@5 is under the tombstone at 6 ≤ 7; c@4 under it too; d@8 is newer than both.
        assert_eq!(
            run(&mut gc, &es),
            [Keep, Keep, Shadowed, Shadowed, Keep, Keep]
        );
        assert!(gc.keeps_tombstone(&tomb(b"b", b"d", 6)));
        let gc = Gc::new(7, (true, None), Tombs::new(vec![]), vec![]);
        assert!(!gc.keeps_tombstone(&tomb(b"b", b"d", 6)));
        assert!(gc.keeps_tombstone(&tomb(b"b", b"d", 8)));
        // A tombstone's end is exclusive: the key at its end is not covered.
        let t = Tombs::new(vec![tomb(b"b", b"d", 6)]);
        let mut gc = Gc::new(7, (false, None), t, vec![]);
        assert_eq!(
            run(&mut gc, &[put(b"c", 1), put(b"d", 2)]),
            [Shadowed, Keep]
        );
        // A tombstone above the horizon shadows nothing yet.
        let t = Tombs::new(vec![tomb(b"a", b"z", 9)]);
        let mut gc = Gc::new(7, (true, None), t, vec![]);
        assert_eq!(run(&mut gc, &[put(b"k", 3)]), [Keep]);
    }

    #[test]
    fn duplicates_and_drops() {
        let drops = vec![(KeyRange::new(b"m", b"n"), 5)];
        let mut gc = Gc::new(0, (false, None), Tombs::default(), drops);
        let es = [
            put(b"a", 3),
            put(b"a", 3),
            put(b"m", 4),
            put(b"m", 6),
            put(b"m", 6),
        ];
        // In merge order m@6 comes before m@4.
        let es = [es[0], es[1], es[3], es[4], es[2]];
        assert_eq!(
            run(&mut gc, &es),
            [Keep, Duplicate, Keep, Duplicate, Dropped]
        );
        assert_eq!(gc.tombstones().len(), 0);
        // A drop at 5 hides versions below 5, not the one at 5.
        let drops = vec![(KeyRange::new(b"m", b"n"), 5)];
        let mut gc = Gc::new(0, (false, None), Tombs::default(), drops);
        assert_eq!(run(&mut gc, &[put(b"m", 5), put(b"m", 4)]), [Keep, Dropped]);
    }

    #[test]
    fn a_mark_ends_its_rows_and_stays_while_some_may_be_left() {
        const P: [u8; 16] = *b"databasetab_ind_";
        static MARK: [u8; 9] = *b"over\x09\0\0\0\0";
        let mark = |ts| EntryRef {
            value: &MARK,
            ..put(&P, ts)
        };
        let es = [
            mark(5),
            put(b"databasetab_ind_a", 6),
            put(b"databasetab_ind_a", 5),
            del(b"databasetab_ind_b", 4),
            put(b"databasetab_inda", 4),
        ];
        let judged = |horizon, bottom, end: Option<&[u8]>| {
            let end = end.map(<[u8]>::to_vec);
            let mut gc = Gc::new(horizon, (bottom, end), Tombs::default(), vec![]);
            run(&mut gc, &es)
        };
        // Whoever reads at 4 may see them.
        assert_eq!(judged(4, true, None), [Keep, Keep, Keep, Delete, Keep]);
        let rows = [Keep, Shadowed, Shadowed, Keep];
        let with = |mark| [&[mark], &rows[..]].concat();
        assert_eq!(judged(5, false, None), with(Keep));
        assert_eq!(judged(5, true, None), with(Delete));
        // The job may leave files with rows of it out.
        assert_eq!(judged(5, true, Some(b"databasetab_ind_z")), with(Keep));
        assert_eq!(judged(5, true, Some(b"databasetab_ind`")), with(Delete));
        assert_eq!(judged(5, true, Some(b"e")), with(Delete));
        // One that is above the horizon ends nothing yet, nor does another row there.
        let mut gc = Gc::new(9, (true, None), Tombs::default(), vec![]);
        let row = [put(&P, 5), put(b"databasetab_ind_a", 4)];
        assert_eq!(run(&mut gc, &row), [Keep, Keep]);
    }
}

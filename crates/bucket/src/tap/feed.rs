//! The taps on one bucket's memory, and how a commit finds those that its rows are for: a bucket
//! has the indexes of many databases, and a commit does not look at the others.

use std::ops::Range;
use std::sync::{Arc, Mutex, Weak};

use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

use super::{Copied, Shared, Tap, Untapped, Waiting, log};
use crate::memtable::Write;
use crate::parts::Frozen;

/// In the order of where their ranges start.
#[derive(Debug, Default)]
pub(crate) struct Taps(Vec<Fed>);

#[derive(Debug)]
struct Fed {
    range: Arc<KeyRange>,
    /// Of the ranges up to this one, one that ends last; or one that did, and is gone.
    reach: Arc<KeyRange>,
    /// The first bytes of where that one ends, which nearly always tell.
    head: u128,
    tap: Weak<Shared>,
    gone: bool,
}

/// Whether `range` ends after `key`.
fn beyond(range: &KeyRange, key: &[u8]) -> bool {
    range.end.as_deref().is_none_or(|end| end > key)
}

/// The first bytes of `key`: of two keys that differ in them, the one with the lower is the lower.
fn head(key: &[u8]) -> u128 {
    if let Some(head) = key.first_chunk() {
        return u128::from_be_bytes(*head);
    }
    let mut head = [0; 16];
    head[..key.len()].copy_from_slice(key);
    u128::from_be_bytes(head)
}

/// How many of `taps` have a range that ends after `key` neither themselves nor before them.
fn ended_before(taps: &[Fed], key: &[u8]) -> usize {
    let of = head(key);
    taps.partition_point(|f| f.head < of || f.head == of && !beyond(&f.reach, key))
}

/// Which of `writes`, in rising order of their keys, are of `range`.
fn within(range: &KeyRange, writes: &[Write]) -> Range<usize> {
    let from = writes.partition_point(|(k, _)| **k < *range.start);
    let len = writes[from..].partition_point(|(k, _)| beyond(range, k));
    from..from + len
}

impl Taps {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Calls `f` for each that is still held and goes on.
    fn each(&mut self, mut f: impl FnMut(&mut Waiting)) {
        self.0.retain(|fed| {
            let Some(tap) = fed.tap.upgrade() else {
                return false;
            };
            let mut waiting = tap.lock();
            if waiting.ended.is_none() {
                f(&mut waiting);
            }
            waiting.ended.is_none()
        });
    }

    pub(crate) fn add(&mut self, range: KeyRange, limit: usize, frozen: &[Arc<Frozen>]) -> Tap {
        let range = Arc::new(range);
        let shared = Arc::new(Shared {
            range: Arc::clone(&range),
            limit,
            waiting: Mutex::default(),
        });
        self.0.retain(|fed| fed.tap.strong_count() > 0);
        let at = self.0.partition_point(|f| f.range.start <= range.start);
        let fed = Fed {
            reach: Arc::clone(&range),
            head: 0,
            range,
            tap: Arc::downgrade(&shared),
            gone: false,
        };
        self.0.insert(at, fed);
        let mut reach: Option<Arc<KeyRange>> = None;
        for fed in &mut self.0 {
            let most = reach.take().filter(|r| match &fed.range.end {
                Some(end) => beyond(r, end),
                None => r.end.is_none(),
            });
            let most = most.unwrap_or_else(|| Arc::clone(&fed.range));
            fed.head = most.end.as_deref().map_or(u128::MAX, head);
            fed.reach = Arc::clone(&most);
            reach = Some(most);
        }
        Tap {
            shared,
            frozen: frozen.iter().rev().cloned().collect(),
            copy: Copied::default(),
            last: None,
        }
    }

    /// Writes committed at `ts`, in rising order of their keys, are about to be applied.
    #[cold]
    pub(crate) fn commit(&mut self, ts: Timestamp, writes: &[Write]) {
        let (Some((first, _)), Some((last, _))) = (writes.first(), writes.last()) else {
            return;
        };
        let taps = &mut self.0;
        let mut i = ended_before(taps, first);
        let mut any_gone = false;
        while let Some(fed) = taps.get_mut(i)
            && *fed.range.start <= **last
        {
            let rows = within(&fed.range, writes);
            i += 1;
            if rows.is_empty() {
                // The first write after its start is past its end: on to a range that may have it.
                let next = &writes[rows.start].0;
                i += ended_before(&taps[i..], next);
                continue;
            }
            fed.gone = !fed.give(ts, &writes[rows]);
            any_gone |= fed.gone;
        }
        if any_gone {
            taps.retain(|f| !f.gone);
        }
    }

    /// A freeze cut `part`.
    pub(crate) fn freeze(&mut self, part: &Arc<Frozen>) {
        self.each(|waiting| {
            if !waiting.copied {
                waiting.cut = Some(Arc::clone(part));
                waiting.copied = true;
            }
            waiting.log.freeze(part.index());
        });
    }

    pub(crate) fn end(&mut self, why: Untapped) {
        self.each(|waiting| waiting.end(why));
    }
}

impl Fed {
    /// Whether it goes on.
    fn give(&self, ts: Timestamp, rows: &[Write]) -> bool {
        let Some(tap) = self.tap.upgrade() else {
            return false;
        };
        let mut waiting = tap.lock();
        if waiting.kept + waiting.log.bytes() + log::size(rows) > tap.limit {
            waiting.end(Untapped::Full);
        }
        if waiting.ended.is_some() {
            return false;
        }
        for (key, value) in rows {
            waiting.log.row(ts, key, value.as_deref());
        }
        true
    }
}

impl Drop for Taps {
    fn drop(&mut self) {
        self.end(Untapped::Gone);
    }
}

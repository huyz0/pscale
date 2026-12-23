//! The in-memory log of one group: every entry above the purge point, with what has been
//! handed to persistence and what is persisted.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::types::{Entry, Index, Term};

/// Entries `first..=last`, plus the term at `first - 1`.
#[derive(Debug, Clone)]
pub(crate) struct RaftLog {
    entries: VecDeque<Entry>,
    /// Index of `entries[0]` (or of the next entry when empty).
    first: Index,
    /// The term at `first - 1`.
    base_term: Term,
    /// The last index handed to persistence; never above `last()`.
    pub(crate) handed: Index,
    /// The last index known persisted; never above `handed`.
    pub(crate) stable: Index,
    /// A truncation not yet handed to persistence: the log now ends at this index.
    pub(crate) truncated: Option<Index>,
}

impl RaftLog {
    /// An empty log after `base`, at term `base_term`.
    pub(crate) fn new(base: Index, base_term: Term) -> Self {
        Self {
            entries: VecDeque::new(),
            first: base + 1,
            base_term,
            handed: base,
            stable: base,
            truncated: None,
        }
    }

    /// A log restored from storage: every entry is persisted.
    pub(crate) fn restored(base: Index, base_term: Term, entries: Vec<Entry>) -> Self {
        let mut log = Self::new(base, base_term);
        for e in entries {
            assert_eq!(e.index, log.last() + 1, "restored entries are contiguous");
            log.entries.push_back(e);
        }
        log.handed = log.last();
        log.stable = log.last();
        log
    }

    pub(crate) fn first(&self) -> Index {
        self.first
    }

    pub(crate) fn last(&self) -> Index {
        self.first + self.entries.len() as Index - 1
    }

    pub(crate) fn last_term(&self) -> Term {
        self.term(self.last()).unwrap_or(0)
    }

    /// The term at `i`, when known: `first - 1 ..= last`.
    pub(crate) fn term(&self, i: Index) -> Option<Term> {
        if i + 1 == self.first {
            return Some(self.base_term);
        }
        if i < self.first {
            return None;
        }
        self.entries.get((i - self.first) as usize).map(|e| e.term)
    }

    pub(crate) fn entry(&self, i: Index) -> Option<&Entry> {
        if i < self.first {
            return None;
        }
        self.entries.get((i - self.first) as usize)
    }

    /// Whether a log ending at (`term`, `index`) is at least as up to date as this one.
    pub(crate) fn is_up_to_date(&self, term: Term, index: Index) -> bool {
        term > self.last_term() || (term == self.last_term() && index >= self.last())
    }

    /// Entries `lo..=hi`, at most `max_bytes` of them (always at least one).
    pub(crate) fn slice(&self, lo: Index, hi: Index, max_bytes: usize) -> Vec<Entry> {
        let mut out = Vec::new();
        self.slice_into(lo, hi, max_bytes, &mut out);
        out
    }

    /// The held entries in `lo..=hi`, at least one and at most `max_bytes` after the first.
    fn bounded(&self, lo: Index, hi: Index, max_bytes: usize) -> impl Iterator<Item = &Entry> {
        let from = lo.max(self.first);
        let to = hi.min(self.last());
        let mut n = 0;
        let mut size = 0;
        if from <= to {
            for e in self
                .entries
                .range((from - self.first) as usize..=(to - self.first) as usize)
            {
                if n > 0 && size + e.size() > max_bytes {
                    break;
                }
                size += e.size();
                n += 1;
            }
        }
        let start = (from.saturating_sub(self.first)) as usize;
        self.entries.range(start..start + n)
    }

    /// Appends the entries [`RaftLog::slice`] would return to `out`.
    pub(crate) fn slice_into(&self, lo: Index, hi: Index, max_bytes: usize, out: &mut Vec<Entry>) {
        out.extend(self.bounded(lo, hi, max_bytes).cloned());
    }

    /// The entries [`RaftLog::slice`] would return, in one allocation.
    pub(crate) fn shared_slice(&self, lo: Index, hi: Index, max_bytes: usize) -> Arc<[Entry]> {
        self.bounded(lo, hi, max_bytes).cloned().collect()
    }

    /// Appends one entry at `last() + 1`.
    pub(crate) fn push(&mut self, e: Entry) {
        debug_assert_eq!(e.index, self.last() + 1);
        self.entries.push_back(e);
    }

    /// Drops every entry after `i`.
    pub(crate) fn truncate_after(&mut self, i: Index) {
        let keep = i.saturating_sub(self.first - 1) as usize;
        self.entries.truncate(keep);
        if self.handed > i {
            self.handed = i;
            self.truncated = Some(self.truncated.map_or(i, |t| t.min(i)));
        }
        self.stable = self.stable.min(i);
    }

    /// Appends `entries`, which follow `prev`, truncating at the first conflict. Returns the
    /// last index they cover.
    pub(crate) fn append_after(&mut self, entries: &[Entry]) -> Index {
        for e in entries {
            match self.term(e.index) {
                Some(t) if t == e.term => continue,
                Some(_) => {
                    self.truncate_after(e.index - 1);
                    self.push(e.clone());
                }
                None => {
                    if e.index == self.last() + 1 {
                        self.push(e.clone());
                    }
                }
            }
        }
        entries.last().map_or(0, |e| e.index)
    }

    /// Entries not yet handed to persistence; marks them handed.
    pub(crate) fn take_unhanded(&mut self, out: &mut Vec<Entry>) {
        let from = self.handed + 1;
        self.slice_into(from, self.last(), usize::MAX, out);
        self.handed = self.last();
    }

    /// Bytes of the entries in `lo..=hi`, as they count against the log's bounds.
    pub(crate) fn bytes(&self, lo: Index, hi: Index) -> usize {
        let skip = lo.saturating_sub(self.first) as usize;
        let n = (hi + 1).saturating_sub(lo.max(self.first)) as usize;
        self.entries
            .iter()
            .skip(skip)
            .take(n)
            .map(Entry::size)
            .sum()
    }

    /// Drops entries up to `i`, keeping the term at `i`.
    pub(crate) fn purge(&mut self, i: Index) {
        while self.first <= i && !self.entries.is_empty() {
            let e = self.entries.pop_front().expect("not empty");
            self.base_term = e.term;
            self.first += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;
    use crate::types::EntryKind;

    /// Ten entries of 100 counted bytes each (68 of data, 32 of overhead).
    fn log() -> RaftLog {
        let entries = (1..=10)
            .map(|index| Entry {
                term: 1,
                index,
                kind: EntryKind::Normal,
                data: Bytes::from(vec![0u8; 68]),
            })
            .collect();
        RaftLog::restored(0, 0, entries)
    }

    #[test]
    fn a_slice_holds_at_most_max_bytes_and_at_least_one_entry() {
        let l = log();
        assert_eq!(l.entry(1).unwrap().size(), 100);
        let n = |max| l.slice(1, 10, max).len();
        assert_eq!(n(250), 2);
        assert_eq!(n(300), 3, "exactly max fits");
        assert_eq!(n(0), 1, "always one");
        assert_eq!(n(usize::MAX), 10);
        assert_eq!(l.shared_slice(3, 10, 200).len(), 2);
        assert_eq!(l.slice(9, 20, usize::MAX).len(), 2, "clamped to the last");
    }

    #[test]
    fn truncation_and_purge_keep_the_indexes_straight() {
        let mut l = log();
        l.truncate_after(6);
        assert_eq!(l.last(), 6);
        assert_eq!(l.truncated, Some(6));
        l.purge(3);
        assert_eq!((l.first(), l.last()), (4, 6));
        assert_eq!(l.term(3), Some(1));
        l.truncate_after(1);
        assert_eq!(l.last(), 3, "below the purge point nothing is held");
    }

    #[test]
    fn truncating_only_unhanded_entries_hands_no_truncation_to_the_driver() {
        let mut l = log();
        l.truncate_after(10);
        assert_eq!(l.truncated, None, "nothing past the end");
        l.push(Entry {
            term: 2,
            index: 11,
            kind: EntryKind::Normal,
            data: Bytes::new(),
        });
        // The driver never saw 11: dropping it again needs no truncation on disk.
        l.truncate_after(10);
        assert_eq!((l.last(), l.handed, l.truncated), (10, 10, None));
    }
}

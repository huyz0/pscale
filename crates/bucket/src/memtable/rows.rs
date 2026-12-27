//! All keys of a range with their versions: those of the tree and those of the sheets.

use std::ops::Bound;

use pscale_clock::Timestamp;

use super::sheets::Rows;
use super::{Chains, Entry, Memtable, Slot, Version, VersionRef, seen, version_ref};

/// A key and its versions.
#[derive(Clone, Copy, Debug)]
pub(super) struct Keyed<'a> {
    pub(super) key: &'a [u8],
    /// The one that a sheet has: the oldest.
    first: Option<VersionRef<'a>>,
    /// The others, oldest first.
    chain: &'a [Version],
}

impl<'a> Keyed<'a> {
    pub(super) fn of((key, chain): Slot<'a>) -> Self {
        let first = None;
        Self { key, first, chain }
    }

    /// The newest version at or before `ts`.
    #[inline]
    pub(super) fn visible(&self, ts: Timestamp) -> Option<VersionRef<'a>> {
        let found = seen(self.chain, ts).map(version_ref);
        found.or(self.first.filter(|v| v.ts <= ts))
    }

    /// Every version, oldest first.
    pub(super) fn versions(self) -> impl DoubleEndedIterator<Item = VersionRef<'a>> {
        self.first
            .into_iter()
            .chain(self.chain.iter().map(version_ref))
    }

    #[inline]
    pub(super) fn entry(&self, ts: Timestamp) -> Entry<'a> {
        let newest = self.chain.last().map(|v| v.ts);
        let newest = newest.or(self.first.map(|v| v.ts));
        Entry {
            key: self.key,
            visible: self.visible(ts),
            newest: newest.unwrap_or(Timestamp::ZERO),
        }
    }
}

/// The keys of a tree, which `I` gives, and those of sheets, as one.
#[derive(Clone, Debug)]
pub(super) struct Merged<'a, I> {
    pub(super) tree: I,
    /// The next key of the tree, if it was looked at.
    slot: Option<Slot<'a>>,
    pub(super) rows: Rows<'a>,
    /// Rows of the sheet at hand before this one are below that key.
    free: usize,
}

impl<'a, I: Iterator<Item = Slot<'a>>> Merged<'a, I> {
    pub(super) fn new(tree: I, rows: Rows<'a>) -> Self {
        Self {
            tree,
            slot: None,
            rows,
            free: 0,
        }
    }

    /// Whether what is left is the tree's only.
    #[inline]
    pub(super) fn is_tree(&self) -> bool {
        self.rows.held.is_none() && self.slot.is_none()
    }

    /// The next key where there are sheets.
    fn step(&mut self) -> Option<Keyed<'a>> {
        let was = self.rows.held;
        if !self.rows.has_row() {
            return { self.slot.take() }
                .or_else(|| self.tree.next())
                .map(Keyed::of);
        }
        let held = self.rows.held?;
        if was.is_none_or(|was| !std::ptr::eq(was, held)) {
            self.free = 0;
        }
        if self.rows.at >= self.free {
            if self.slot.is_none() {
                self.slot = self.tree.next();
            }
            let Some(slot) = self.slot else {
                self.free = self.rows.to;
                return self.row(held);
            };
            let (below, found) = match held.sheet.search(&slot.0) {
                Ok(i) => (i, true),
                Err(i) => (i, false),
            };
            if below <= self.rows.at {
                self.slot = None;
                let mut key = Keyed::of(slot);
                if found && below == self.rows.at {
                    key.first = Some(self.rows.take(held).1);
                }
                return Some(key);
            }
            self.free = below.min(self.rows.to);
        }
        self.row(held)
    }

    /// A stretch of rows of one sheet with no key of the tree among them, from which up to which, if one is
    /// next. Whoever took some of them says so in `rows.at`.
    #[inline]
    pub(super) fn stretch(&mut self) -> Option<(&'a super::sheets::Held, usize, usize)> {
        let held = self.rows.held?;
        (self.rows.at < self.free).then_some((held, self.rows.at, self.free))
    }

    #[inline]
    fn row(&mut self, held: &'a super::sheets::Held) -> Option<Keyed<'a>> {
        let (key, version) = self.rows.take(held);
        Some(Keyed {
            key,
            first: Some(version),
            chain: &[],
        })
    }
}

impl<'a, I: Iterator<Item = Slot<'a>>> Iterator for Merged<'a, I> {
    type Item = Keyed<'a>;

    #[inline]
    fn next(&mut self) -> Option<Keyed<'a>> {
        if self.is_tree() {
            return self.tree.next().map(Keyed::of);
        }
        self.step()
    }
}

impl Memtable {
    /// The keys in a range; none in an empty or inverted one.
    pub(super) fn keyed(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Merged<'_, Chains<'_>> {
        let (range, rows) = self.both(start, end);
        Merged::new(range, rows)
    }
}

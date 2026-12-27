//! Ranges of a tree's keys, and where they start and end.

use std::ops::Bound;

use pscale_sst::block::prefetch;

use super::{Leaf, NONE, Place, RUN, Slot, Tree};

fn key_of(bound: Bound<&[u8]>) -> Option<&[u8]> {
    match bound {
        Bound::Included(key) | Bound::Excluded(key) => Some(key),
        Bound::Unbounded => None,
    }
}

impl<V> Leaf<V> {
    /// Whether a range that starts here may end here. The heads tell nothing of a key that differs
    /// before them.
    fn is_beside(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        let skip = self.heads.skip as usize;
        let (Some(end), start) = (key_of(end), key_of(start).unwrap_or_default()) else {
            return false;
        };
        self.heads.open || start.get(..skip) == end.get(..skip)
    }
}

impl<V> Tree<V> {
    /// The leaf where a range that starts or ends there does.
    fn leaf_of(&self, bound: Bound<&[u8]>, is_end: bool) -> u32 {
        match key_of(bound) {
            Some(key) => self.down(key),
            None if is_end => self.last,
            None => 0,
        }
    }

    /// The first place in a leaf whose key is not below a range that starts there, or the first one
    /// behind a range that ends there.
    fn edge(&self, leaf: u32, bound: Bound<&[u8]>, is_end: bool) -> Place {
        let slots = self.leaf(leaf);
        let (key, past) = match bound {
            Bound::Unbounded if is_end => (Err(slots.slots.len()), false),
            Bound::Unbounded => (Err(0), false),
            Bound::Included(key) => (slots.search(key), is_end),
            Bound::Excluded(key) => (slots.search(key), !is_end),
        };
        let at = key.map_or_else(|at| at, |at| at + usize::from(past));
        Place {
            leaf,
            at: at as u32,
        }
    }

    /// The places where a range starts and ends.
    fn edges(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> (Place, Place) {
        let leaf = self.leaf_of(start, false);
        let slots = self.leaf(leaf);
        if slots.is_beside(start, end) {
            // Most ranges end where they start, and then both keys are waited for at once.
            for key in [key_of(start), key_of(end)].into_iter().flatten() {
                prefetch(slots.near(key).1.first().and_then(|(key, _)| key.first()));
            }
            let to = self.edge(leaf, end, true);
            if (to.at as usize) < slots.slots.len() {
                return (self.edge(leaf, start, false), to);
            }
        }
        let to = self.edge(self.leaf_of(end, true), end, true);
        (self.edge(leaf, start, false), to)
    }

    /// What it has for the key at a place, if there is one.
    pub(crate) fn at(&self, p: Place) -> Option<&V> {
        let leaf = self.leaves.get(p.leaf as usize / RUN)?;
        let slots = &leaf.get(p.leaf as usize % RUN)?.slots;
        slots.get(p.at as usize).map(|(_, value)| value)
    }

    /// The place behind the last key.
    pub(crate) fn end(&self) -> Place {
        let leaf = self.last;
        let at = self
            .leaves
            .first()
            .map_or(0, |_| self.leaf(leaf).slots.len()) as u32;
        Place { leaf, at }
    }

    /// The place of the key before a place.
    pub(crate) fn before(&self, p: Place) -> Option<Place> {
        if let Some(at) = p.at.checked_sub(1) {
            return Some(Place { at, ..p });
        }
        self.leaves.first()?;
        let leaf = self.leaf(p.leaf).before;
        let at = (leaf != NONE).then(|| self.leaf(leaf).slots.len() as u32 - 1)?;
        Some(Place { leaf, at })
    }

    /// The place of the first key that is not below `key`, or [`Tree::end`].
    pub(crate) fn place_from(&self, key: &[u8]) -> Place {
        let (Ok(p) | Err(p)) = self.find(key);
        if self.at(p).is_some() || self.leaves.is_empty() {
            return p;
        }
        // Behind the last key of its leaf, the next leaf has it.
        match self.leaf(p.leaf).next {
            NONE => p,
            leaf => Place { leaf, at: 0 },
        }
    }

    /// A range without keys.
    pub(crate) fn none(&self) -> Range<'_, V> {
        let end = Place { leaf: 0, at: 0 };
        Range {
            tree: self,
            slots: [].iter(),
            leaf: 0,
            end,
        }
    }

    /// The keys from `start` to `end`, which is not below it.
    pub(crate) fn range(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Range<'_, V> {
        if self.leaves.is_empty() {
            return self.none();
        }
        let (from, end) = self.edges(start, end);
        let mut range = Range {
            tree: self,
            slots: [].iter(),
            leaf: from.leaf,
            end,
        };
        range.enter(from.at as usize);
        range
    }

    /// The key with `n` keys of the range from it on, one at least; none if it has fewer.
    pub(crate) fn nth_back(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        n: usize,
    ) -> Option<&[u8]> {
        if self.leaves.is_empty() {
            return None;
        }
        let (from, mut to) = self.edges(start, end);
        let mut n = n.max(1);
        while to.leaf != from.leaf && n > to.at as usize {
            n -= to.at as usize;
            to.leaf = self.leaf(to.leaf).before;
            to.at = self.leaf(to.leaf).slots.len() as u32;
        }
        let at = (to.at as usize).checked_sub(n)?;
        let is_in = to.leaf != from.leaf || at >= from.at as usize;
        is_in.then(|| &*self.leaf(to.leaf).slots[at].0)
    }
}

/// Keys in order, each with what the tree has for it.
#[derive(Debug)]
pub(crate) struct Range<'a, V> {
    tree: &'a Tree<V>,
    slots: std::slice::Iter<'a, Slot<V>>,
    leaf: u32,
    end: Place,
}

impl<V> Clone for Range<'_, V> {
    fn clone(&self) -> Self {
        Self {
            slots: self.slots.clone(),
            ..*self
        }
    }
}

impl<'a, V> Range<'a, V> {
    /// Nothing more of the same tree.
    pub(crate) fn ended(&self) -> Self {
        self.tree.none()
    }

    /// The keys left that lie beside the next one.
    pub(crate) fn beside(&self) -> &'a [Slot<V>] {
        self.slots.as_slice()
    }

    /// Goes on in its leaf from `at`.
    fn enter(&mut self, at: usize) {
        let leaf = self.tree.leaf(self.leaf);
        let end = if self.leaf == self.end.leaf {
            self.end.at as usize
        } else {
            leaf.slots.len()
        };
        self.slots = leaf.slots.get(at..end).unwrap_or_default().iter();
        if self.leaf != self.end.leaf {
            prefetch(Some(&self.tree.leaf(leaf.next).slots));
        }
    }
}

impl<'a, V> Iterator for Range<'a, V> {
    type Item = &'a Slot<V>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(slot) = self.slots.next() {
                return Some(slot);
            }
            if self.leaf == self.end.leaf {
                return None;
            }
            self.leaf = self.tree.leaf(self.leaf).next;
            self.enter(0);
        }
    }
}

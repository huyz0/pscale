//! The memtable's map: a B+tree whose nodes keep few bytes of each key side by side.
//!
//! Keys lie on the heap, each where its commit left it. A search of a tree that has only their
//! places waits for memory at each key it compares. Here a node tells most keys apart by their
//! heads, the four or eight bytes behind what all keys of the node have in common, and a search reads one
//! key at last. What a search reads next is known a step ahead, so many go down at once and wait
//! together ([`Tree::get_many`]). Nothing is ever taken out: a memtable is dropped as a whole.

use pscale_sst::block::prefetch;

use heads::{Heads, common};
pub(super) use range::Range;

mod heads;
mod range;

/// The keys of a leaf at most.
const LEAF: usize = 32;
/// The keys that tell an inner node's children apart, at most.
const INNER: usize = 64;
/// Leaves in one allocation: the tree grows without moving those it has.
const RUN: usize = 64;
/// The most keys that go down together ([`Memtable::get_many`](super::Memtable::get_many)).
pub const TOGETHER: usize = 64;
/// No leaf.
const NONE: u32 = u32::MAX;

/// What a node's keys are not below, and what they are below; none at the ends of the tree.
type Bounds<K> = (Option<K>, Option<K>);

pub(super) type Slot<V> = (Box<[u8]>, V);

#[derive(Debug)]
#[repr(align(64))]
struct Leaf<V> {
    heads: Heads<u32, LEAF>,
    slots: Vec<Slot<V>>,
    next: u32,
    before: u32,
    /// Where the last key went in.
    last: u32,
}

impl<V> Leaf<V> {
    fn search(&self, key: &[u8]) -> Result<usize, usize> {
        let (lo, near) = self.near(key);
        let found = near.binary_search_by(|s| (*s.0).cmp(key));
        found.map(|i| lo + i).map_err(|i| lo + i)
    }

    /// The slots that may have `key`, and which is the first of them.
    #[inline]
    fn near(&self, key: &[u8]) -> (usize, &[Slot<V>]) {
        let first = || self.slots.first().map_or(&[][..], |s| &s.0);
        let (lo, hi) = self.heads.near(key, self.slots.len(), first);
        (lo, &self.slots[lo..hi])
    }

    fn keys(slots: &[Slot<V>]) -> impl Iterator<Item = &[u8]> + Clone {
        slots.iter().map(|s| &*s.0)
    }
}

#[derive(Debug)]
#[repr(align(64))]
struct Inner {
    heads: Heads<u64, INNER>,
    /// The child at `i + 1` has the keys from `keys[i]` on.
    keys: Vec<Box<[u8]>>,
    children: [u32; INNER + 1],
}

impl Inner {
    /// Which child has `key`.
    #[inline]
    fn child(&self, key: &[u8]) -> usize {
        let first = || self.keys.first().map_or(&[][..], |k| &**k);
        let (lo, hi) = self.heads.near(key, self.keys.len(), first);
        lo + self.keys[lo..hi].partition_point(|k| **k <= *key)
    }

    /// Puts a child behind the one at `at`.
    fn insert(&mut self, at: usize, key: Box<[u8]>, child: u32) {
        let fits = (self.heads).insert(at, self.keys.len(), &key, &self.keys[0]);
        self.put(at, key, child);
        if !fits {
            self.bound(None, None);
        }
    }

    /// [`Inner::insert`] without the heads.
    fn put(&mut self, at: usize, key: Box<[u8]>, child: u32) {
        self.children
            .copy_within(at + 1..self.keys.len() + 1, at + 2);
        self.children[at + 1] = child;
        self.keys.insert(at, key);
    }

    /// Makes the heads of its keys, which lie from `low` up to `high`.
    fn bound(&mut self, low: Option<&[u8]>, high: Option<&[u8]>) {
        self.heads = Heads::new(self.keys.iter().map(|k| &**k), low, high);
    }
}

/// Where a key is, or where it would go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    leaf: u32,
    at: u32,
}

/// What the keys of a leaf are below, once somebody asked: none at the end of the tree.
#[derive(Debug, Default)]
pub(super) enum End {
    #[default]
    Unknown,
    At(Option<Box<[u8]>>),
}

/// The map.
#[derive(Debug)]
pub(super) struct Tree<V> {
    /// [`RUN`] leaves each but for the last; the first leaf has the lowest keys.
    leaves: Vec<Vec<Leaf<V>>>,
    inner: Vec<Inner>,
    /// An inner node, or the only leaf if `height` is zero.
    root: u32,
    height: u32,
    /// The leaf with the highest keys.
    last: u32,
    len: usize,
}

impl<V> Default for Tree<V> {
    fn default() -> Self {
        Self {
            leaves: Vec::new(),
            inner: Vec::new(),
            root: 0,
            height: 0,
            last: 0,
            len: 0,
        }
    }
}

impl<V> Tree<V> {
    /// How many keys it has.
    pub(super) fn len(&self) -> usize {
        self.len
    }

    #[inline]
    fn leaf(&self, i: u32) -> &Leaf<V> {
        &self.leaves[i as usize / RUN][i as usize % RUN]
    }

    #[inline]
    fn leaf_mut(&mut self, i: u32) -> &mut Leaf<V> {
        &mut self.leaves[i as usize / RUN][i as usize % RUN]
    }

    /// The leaf that has `key` if any has.
    #[inline]
    fn down(&self, key: &[u8]) -> u32 {
        (0..self.height).fold(self.root, |at, _| {
            let node = &self.inner[at as usize];
            node.children[node.child(key)]
        })
    }

    /// Where `key` is, or else where it goes in.
    #[inline]
    pub(super) fn find(&self, key: &[u8]) -> Result<Place, Place> {
        if self.leaves.is_empty() {
            return Err(Place { leaf: 0, at: 0 });
        }
        let leaf = self.down(key);
        let place = |at| Place {
            leaf,
            at: at as u32,
        };
        self.leaf(leaf).search(key).map(place).map_err(place)
    }

    /// What it has for `key`.
    #[inline]
    pub(super) fn get(&self, key: &[u8]) -> Option<&V> {
        let p = self.find(key).ok()?;
        Some(&self.leaf(p.leaf).slots[p.at as usize].1)
    }

    /// The first key not below `key`, and what it has for it.
    #[inline]
    pub(super) fn first_from(&self, key: &[u8]) -> Option<&Slot<V>> {
        self.beside_from(key).first()
    }

    /// The first key that is not below `key`, and those behind it that lie beside it.
    pub(super) fn beside_from(&self, key: &[u8]) -> &[Slot<V>] {
        if self.leaves.is_empty() {
            return &[];
        }
        let (Ok(p) | Err(p)) = self.find(key);
        let leaf = self.leaf(p.leaf);
        match &leaf.slots[p.at as usize..] {
            // Behind the last key of its leaf, the next leaf has it.
            [] if leaf.next != NONE => &self.leaf(leaf.next).slots,
            found => found,
        }
    }

    /// The key at a place, if there is one, and what it has for it.
    pub(super) fn at_mut(&mut self, p: Place) -> Option<(&[u8], &mut V)> {
        let leaves = self.leaves.get_mut(p.leaf as usize / RUN)?;
        let leaf = leaves.get_mut(p.leaf as usize % RUN)?;
        let (key, value) = leaf.slots.get_mut(p.at as usize)?;
        Some((key, value))
    }

    /// The place after that of a key.
    #[inline]
    pub(super) fn after(&self, p: Place) -> Place {
        let leaf = self.leaf(p.leaf);
        if p.at as usize + 1 < leaf.slots.len() || leaf.next == NONE {
            return Place { at: p.at + 1, ..p };
        }
        Place {
            leaf: leaf.next,
            at: 0,
        }
    }

    /// Whether `key` goes in at `p`, which [`Tree::insert`] returned for a lower one. `end` is of that leaf, and
    /// of those that [`Tree::insert`] went on to from it.
    pub(super) fn goes_on(&self, p: Place, key: &[u8], end: &mut End) -> bool {
        let leaf = self.leaf(p.leaf);
        if let Some((next, _)) = leaf.slots.get(p.at as usize) {
            return *key < **next;
        }
        if leaf.next == NONE {
            return true;
        }
        if let End::Unknown = end {
            // The way to its last key.
            let last = leaf.slots.last().map_or(&[][..], |s| &s.0);
            let (mut high, mut node) = (None, self.root);
            for _ in 0..self.height {
                let inner = &self.inner[node as usize];
                let i = inner.child(last);
                high = inner.keys.get(i).or(high);
                node = inner.children[i];
            }
            *end = End::At(high.cloned());
        }
        matches!(end, End::At(high) if high.as_ref().is_none_or(|h| *key < **h))
    }

    /// [`Tree::get`] of each of `keys`, all at once: puts into `found` what the tree has for those it
    /// has. `ask` is given what is likely to be found, to ask for what that points to.
    pub(super) fn get_many<'a>(
        &'a self,
        keys: &[&[u8]],
        found: &mut [Option<&'a V>],
        ask: impl Fn(&'a Slot<V>),
    ) {
        if self.leaves.is_empty() {
            return;
        }
        for (keys, found) in keys.chunks(TOGETHER).zip(found.chunks_mut(TOGETHER)) {
            let mut at = [self.root; TOGETHER];
            for level in (0..self.height).rev() {
                let mut asked = NONE;
                for (at, key) in at.iter_mut().zip(keys) {
                    let node = &self.inner[*at as usize];
                    *at = node.children[node.child(key)];
                    if *at != asked {
                        asked = *at;
                        self.ask_node(level, asked);
                    }
                }
            }
            let mut near: [&[Slot<V>]; TOGETHER] = [&[]; TOGETHER];
            for ((near, at), key) in near.iter_mut().zip(at).zip(keys) {
                *near = self.leaf(at).near(key).1;
                prefetch(near.first());
                prefetch(near.first().map(|s| &s.1));
            }
            near.iter().filter_map(|n| n.first()).for_each(&ask);
            for ((near, key), found) in near.iter().zip(keys).zip(found) {
                let i = near.binary_search_by(|s| (*s.0).cmp(key));
                *found = i.ok().map(|i| &near[i].1);
            }
        }
    }

    /// Asks for a node `level` steps above the leaves.
    #[inline]
    fn ask_node(&self, level: u32, at: u32) {
        if level == 0 {
            let leaf = self.leaves[at as usize / RUN].get(at as usize % RUN);
            prefetch(leaf);
            let heads = leaf.map(|l| &l.heads.of[..]).unwrap_or_default();
            heads.chunks(16).for_each(|line| prefetch(line.last()));
            prefetch(leaf.map(|l| &l.last));
            return;
        }
        let node = self.inner.get(at as usize);
        prefetch(node);
        let heads = node.map(|n| &n.heads.of[..]).unwrap_or_default();
        heads.chunks(8).for_each(|line| prefetch(line.last()));
        prefetch(node.map(|n| &n.keys));
    }

    /// Adds a key that is not there, at the place where [`Tree::find`] says it goes. Returns the place behind
    /// it, unless the leaf's keys end elsewhere now.
    pub(super) fn insert(&mut self, p: Place, key: Box<[u8]>, value: V) -> Option<Place> {
        self.len += 1;
        if self.leaves.is_empty() {
            let heads = Heads::new(std::iter::once(&*key), None, None);
            let slots = vec![(key, value)];
            self.push_leaf(Leaf {
                heads,
                slots,
                next: NONE,
                before: NONE,
                last: 0,
            });
            return Some(Place { leaf: 0, at: 1 });
        }
        let at = p.at as usize;
        let leaf = self.leaf_mut(p.leaf);
        let n = leaf.slots.len();
        if n == LEAF {
            return self.split(p, key, value);
        }
        let fits = leaf.heads.insert(at, n, &key, &leaf.slots[0].0);
        leaf.slots.insert(at, (key, value));
        leaf.last = p.at;
        if !fits {
            leaf.heads = Heads::new(Leaf::keys(&leaf.slots), None, None);
        }
        Some(Place { at: p.at + 1, ..p })
    }

    fn push_leaf(&mut self, leaf: Leaf<V>) -> u32 {
        if self.leaves.last().is_none_or(|l| l.len() == RUN) {
            // The first run grows by itself: most memtables are small.
            let room = if self.leaves.is_empty() { 1 } else { RUN };
            self.leaves.push(Vec::with_capacity(room));
        }
        let runs = self.leaves.len() - 1;
        let run = &mut self.leaves[runs];
        run.push(leaf);
        (runs * RUN + run.len() - 1) as u32
    }

    /// [`Tree::insert`] into a full leaf.
    #[inline(never)]
    fn split(&mut self, p: Place, key: Box<[u8]>, value: V) -> Option<Place> {
        // The way down again, and the keys that bound the leaf.
        let (mut path, mut bounds) = (Vec::new(), (None, None));
        let mut node = self.root;
        for _ in 0..self.height {
            let inner = &self.inner[node as usize];
            let i = inner.child(&key);
            path.push((node, i));
            bounds = narrowed(bounds, &inner.keys, i);
            node = inner.children[i];
        }
        let (low, high): Bounds<Box<[u8]>> = (bounds.0.map(Box::from), bounds.1.map(Box::from));
        let at = p.at as usize;
        let new = self.leaves.len() * RUN - RUN + self.leaves[self.leaves.len() - 1].len();
        let leaf = self.leaf_mut(p.leaf);
        // Keys that come in order fill their leaves: the next one goes behind this one.
        let in_order = p.at == leaf.last + 1;
        let cut = if in_order { at } else { LEAF / 2 };
        let mut right = Vec::with_capacity(LEAF);
        right.extend(leaf.slots.drain(cut..));
        let goes_right = at > cut || right.is_empty();
        let last = if goes_right { at - cut } else { at };
        let to = if goes_right {
            &mut right
        } else {
            &mut leaf.slots
        };
        to.insert(last, (key, value));
        let (below, above) = (&leaf.slots[leaf.slots.len() - 1].0, &right[0].0);
        let sep: Box<[u8]> = Box::from(&above[..common(below, above) + 1]);
        leaf.heads = Heads::new(Leaf::keys(&leaf.slots), low.as_deref(), Some(&sep));
        leaf.last = if goes_right { NONE - 1 } else { last as u32 };
        let next = std::mem::replace(&mut leaf.next, new as u32);
        let heads = Heads::new(Leaf::keys(&right), Some(&sep), high.as_deref());
        let last = if goes_right { last as u32 } else { NONE - 1 };
        let new = self.push_leaf(Leaf {
            heads,
            slots: right,
            next,
            before: p.leaf,
            last,
        });
        if next == NONE {
            self.last = new;
        } else {
            self.leaf_mut(next).before = new;
        }
        self.grow(path, sep, new);
        let at = goes_right.then_some(last)?;
        Some(Place {
            leaf: new,
            at: at + 1,
        })
    }

    /// Puts the node `new`, with the keys from `sep` on, behind the child that `path` leads to.
    fn grow(&mut self, mut path: Vec<(u32, usize)>, mut sep: Box<[u8]>, mut new: u32) {
        while let Some((at, i)) = path.pop() {
            if self.inner[at as usize].keys.len() < INNER {
                return self.inner[at as usize].insert(i, sep, new);
            }
            let bounds = path.iter().fold((None, None), |b, &(up, i)| {
                narrowed(b, &self.inner[up as usize].keys, i)
            });
            let (low, high): Bounds<Box<[u8]>> = (bounds.0.map(Box::from), bounds.1.map(Box::from));
            let id = self.inner.len() as u32;
            let node = &mut self.inner[at as usize];
            // As in a leaf: behind the last child, the others stay.
            let cut = if i == INNER { INNER - 1 } else { INNER / 2 };
            let mut keys = Vec::with_capacity(INNER);
            keys.extend(node.keys.drain(cut + 1..));
            let up = node.keys.pop().unwrap_or_default();
            let mut children = [0; INNER + 1];
            children[..INNER - cut].copy_from_slice(&node.children[cut + 1..]);
            let heads = Heads::new(std::iter::empty(), None, None);
            let mut right = Inner {
                heads,
                keys,
                children,
            };
            if i > cut {
                right.put(i - cut - 1, sep, new);
            } else {
                node.put(i, sep, new);
            }
            node.bound(low.as_deref(), Some(&up));
            right.bound(Some(&up), high.as_deref());
            self.inner.push(right);
            (sep, new) = (up, id);
        }
        let mut children = [0; INNER + 1];
        (children[0], children[1]) = (self.root, new);
        let heads = Heads::new(std::iter::once(&*sep), None, None);
        self.root = self.inner.len() as u32;
        self.inner.push(Inner {
            heads,
            keys: vec![sep],
            children,
        });
        self.height += 1;
    }
}

/// The bounds of the child at `i` of a node with these bounds and `keys`.
fn narrowed<'a>(
    (low, high): Bounds<&'a [u8]>,
    keys: &'a [Box<[u8]>],
    i: usize,
) -> Bounds<&'a [u8]> {
    let below = i.checked_sub(1).and_then(|i| keys.get(i));
    (
        below.map(|k| &**k).or(low),
        keys.get(i).map(|k| &**k).or(high),
    )
}

#[cfg(test)]
mod tests;

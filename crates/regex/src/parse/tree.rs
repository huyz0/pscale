//! The nodes of a pattern's tree, and what their flags say.

use crate::lang::Id;

/// Prefers longer matches.
pub(super) const LONGER: u8 = 1;
/// Prefers shorter matches.
pub(crate) const SHORTER: u8 = 2;
/// Holds parts that prefer one and the other.
pub(super) const MIXED: u8 = 4;
/// A group is in it.
pub(super) const CAP: u8 = 8;
/// A back reference is in it.
pub(crate) const BACKR: u8 = 16;
/// A back reference is to it.
pub(super) const BRUSE: u8 = 32;

/// What of a part's flags holds for what it is in.
pub(super) fn up(f: u8) -> u8 {
    (f & (MIXED | CAP | BACKR)) | ((f << 2) & (f << 1) & MIXED)
}

pub(super) fn messy(f: u8) -> bool {
    f & (MIXED | CAP | BACKR) != 0
}

pub(super) fn preference(f: u8) -> u8 {
    f & (LONGER | SHORTER)
}

pub(super) fn combine(a: u8, b: u8) -> u8 {
    let first = match preference(a) {
        0 => preference(b),
        p => p,
    };
    up(a | b) | first
}

/// What a node of the tree is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    /// Nothing in it matters.
    Leaf,
    /// A back reference to this group, repeated.
    Backref {
        group: usize,
        min: u16,
        max: Option<u16>,
    },
    /// Its two children, one after the other.
    Cat,
    /// One of its children.
    Or,
    /// Its child, repeated.
    Repeat { min: u16, max: Option<u16> },
    /// Its child, which is a group too.
    Group,
}

/// A node of the tree.
#[derive(Debug)]
pub(crate) struct Node {
    pub(crate) op: Op,
    pub(crate) flags: u8,
    /// The group it is, from one.
    pub(crate) group: Option<usize>,
    pub(crate) children: Vec<usize>,
    pub(crate) lang: Id,
}

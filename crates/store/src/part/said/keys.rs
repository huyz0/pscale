//! Keys, rows and bounds in a message.

use std::ops::Bound;

use pscale_txn::wire::{Wire, put_bytes, take_bytes};

/// A key begins with its database's id.
pub(crate) fn take_key<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
    take_bytes(b).filter(|k| k.len() >= 8)
}

/// The same, or an empty one.
pub(crate) fn take_key_or_none<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
    take_bytes(b).filter(|k| k.len() >= 8 || k.is_empty())
}

pub(crate) fn put_some(v: Option<&[u8]>, out: &mut Vec<u8>) {
    v.is_some().put(out);
    if let Some(v) = v {
        put_bytes(v, out);
    }
}

pub(crate) fn take_some<'a>(b: &mut &'a [u8]) -> Option<Option<&'a [u8]>> {
    Some(match bool::take(b)? {
        true => Some(take_bytes(b)?),
        false => None,
    })
}

pub(crate) fn put_bound(bound: Bound<&[u8]>, out: &mut Vec<u8>) {
    let (kind, key) = match bound {
        Bound::Unbounded => (0, &[][..]),
        Bound::Included(k) => (1, k),
        Bound::Excluded(k) => (2, k),
    };
    out.push(kind);
    put_bytes(key, out);
}

pub(crate) fn take_bound<'a>(b: &mut &'a [u8]) -> Option<Bound<&'a [u8]>> {
    let (kind, key) = (u8::take(b)?, take_bytes(b)?);
    Some(match kind {
        0 => Bound::Unbounded,
        1 => Bound::Included(key),
        2 => Bound::Excluded(key),
        _ => return None,
    })
}

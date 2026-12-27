//! Two messages that go as one.

use bytes::Bytes;

use super::PART;

/// The first byte of two of them.
pub(super) const BOTH: u8 = 4;

/// One message that is `first` and then `second`. An opening stays the beginning, as that says whose
/// the channel is; it says itself where it ends.
pub(crate) fn both(first: &[u8], second: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + first.len() + second.len());
    if first.first() != Some(&PART) {
        out.push(BOTH);
        out.extend_from_slice(&(first.len() as u32).to_be_bytes());
    }
    out.extend_from_slice(first);
    out.extend_from_slice(second);
    out
}

/// The messages in `m`: itself, or those that [`both`] put into it.
pub(crate) fn apart(m: Bytes) -> (Bytes, Option<Bytes>) {
    let split = |b: &[u8]| {
        let (len, rest) = b.strip_prefix(&[BOTH])?.split_first_chunk()?;
        let len = u32::from_be_bytes(*len) as usize;
        (len <= rest.len()).then_some(5 + len)
    };
    match split(&m) {
        Some(at) => (m.slice(5..at), Some(m.slice(at..))),
        None => (m, None),
    }
}

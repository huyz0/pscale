//! A small database's metadata region decoded as one page: its section and every index and filter
//! partition in it, each opened, so one read and one decode serve a cold point read's metadata
//! ([SST format](../../../docs/design/sst-format.md) §7). This layout exists only in memory.
//!
//! ```text
//! count: u32  (offset: u64  start: u32  len: u32) × count  payloads
//! ```
//!
//! Entries are in object-offset order; the last is the section.

use crate::error::{Error, Result};

const ENTRY: usize = 16;

/// The largest region page: a 64 KiB region whose partitions decompress past this is refused.
pub const MAX_PAGE: usize = 16 * 1024 * 1024;

/// The length of a region page holding parts of these `(object offset, decoded length)`, in
/// offset order with the section last; refuses one over [`MAX_PAGE`].
pub fn layout(parts: &[(u64, usize)]) -> Result<usize> {
    parts
        .iter()
        .try_fold(4 + parts.len() * ENTRY, |t, p| t.checked_add(p.1))
        .filter(|&t| t <= MAX_PAGE)
        .ok_or(Error::TooLarge(
            "a metadata region that decodes past 16 MiB",
        ))
}

/// Writes the page's head for `parts` (as [`layout`] sized it) into `dst`; returns where the
/// first payload goes. The payloads follow, in order, back to back.
pub fn write_head(dst: &mut [u8], parts: &[(u64, usize)]) -> usize {
    let head = 4 + parts.len() * ENTRY;
    dst[..4].copy_from_slice(&(parts.len() as u32).to_le_bytes());
    let mut at = head as u32;
    for (i, (off, len)) in parts.iter().enumerate() {
        let e = &mut dst[4 + i * ENTRY..4 + (i + 1) * ENTRY];
        e[..8].copy_from_slice(&off.to_le_bytes());
        e[8..12].copy_from_slice(&at.to_le_bytes());
        e[12..].copy_from_slice(&(*len as u32).to_le_bytes());
        at += *len as u32;
    }
    head
}

/// Builds a region page from `(object offset, plaintext)` pairs in offset order, refusing one
/// over [`MAX_PAGE`].
pub fn encode(parts: &[(u64, &[u8])]) -> Result<Vec<u8>> {
    let sizes: Vec<(u64, usize)> = parts.iter().map(|(o, p)| (*o, p.len())).collect();
    let mut out = vec![0u8; layout(&sizes)?];
    let mut at = write_head(&mut out, &sizes);
    for (_, p) in parts {
        out[at..at + p.len()].copy_from_slice(p);
        at += p.len();
    }
    Ok(out)
}

/// A parsed region page, borrowing its bytes.
#[derive(Clone, Copy, Debug)]
pub struct RegionView<'a> {
    buf: &'a [u8],
    count: usize,
}

impl<'a> RegionView<'a> {
    /// Checks the table's bounds.
    pub fn parse(buf: &'a [u8]) -> Result<Self> {
        let count = buf
            .get(..4)
            .map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")) as usize)
            .ok_or(Error::Corrupt("region page"))?;
        let v = RegionView { buf, count };
        if count == 0 || 4 + count * ENTRY > buf.len() {
            return Err(Error::Corrupt("region page"));
        }
        for i in 0..count {
            let (_, s, l) = v.entry(i);
            if s.checked_add(l).is_none_or(|e| e > buf.len()) {
                return Err(Error::Corrupt("region page entry"));
            }
        }
        Ok(v)
    }

    fn entry(&self, i: usize) -> (u64, usize, usize) {
        let e = &self.buf[4 + i * ENTRY..4 + (i + 1) * ENTRY];
        (
            u64::from_le_bytes(e[..8].try_into().expect("8 bytes")),
            u32::from_le_bytes(e[8..12].try_into().expect("4 bytes")) as usize,
            u32::from_le_bytes(e[12..].try_into().expect("4 bytes")) as usize,
        )
    }

    /// The plaintext of the section stored at object offset `offset`.
    pub fn get(&self, offset: u64) -> Option<&'a [u8]> {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (o, s, l) = self.entry(mid);
            match o.cmp(&offset) {
                std::cmp::Ordering::Equal => return Some(&self.buf[s..s + l]),
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }

    /// The database section's plaintext: the last entry.
    pub fn section(&self) -> &'a [u8] {
        let (_, s, l) = self.entry(self.count - 1);
        &self.buf[s..s + l]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_find_each_part_by_offset() {
        let page = encode(&[(100, b"idx"), (140, b"filter"), (200, b"section")]).unwrap();
        let v = RegionView::parse(&page).unwrap();
        assert_eq!(v.get(100), Some(&b"idx"[..]));
        assert_eq!(v.get(140), Some(&b"filter"[..]));
        assert_eq!(v.get(150), None);
        assert_eq!(v.section(), b"section");
        assert!(RegionView::parse(&page[..10]).is_err());
        assert!(RegionView::parse(&page[..page.len() - 1]).is_err());
        assert!(RegionView::parse(&[0, 0, 0, 0]).is_err());
        assert!(RegionView::parse(&[1]).is_err());
        let big = vec![0u8; MAX_PAGE / 2];
        assert!(matches!(
            encode(&[(1, &big), (2, &big), (3, b"s")]),
            Err(Error::TooLarge(_))
        ));
    }
}

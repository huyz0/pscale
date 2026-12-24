//! The filter partitions of many keys. Keys looked up together lie near each other, so most are in the
//! partition of the key before, which is seen by its bounds without a search.

use std::cmp::Ordering;

use super::SectionView;
use crate::entry::cmp_key;
use crate::error::Result;
use crate::index::Handle;

/// [`SectionView::find_filter`] of one key after the other.
pub(crate) struct Filters<'a> {
    sec: SectionView<'a>,
    last: Option<Filter<'a>>,
}

/// The partition of a key, or the gap before it that the key lies in.
struct Filter<'a> {
    /// The last key of the partition before.
    after: Option<&'a [u8]>,
    /// Its own first and last key, and its handle; none behind the last partition.
    own: Option<(&'a [u8], &'a [u8], Handle)>,
}

impl Filter<'_> {
    /// What [`SectionView::find_filter`] says of a key that lies here.
    fn of(&self, key: &[u8]) -> Option<Option<Handle>> {
        if let Some((first, last, handle)) = &self.own
            && cmp_key(first, key).is_le()
        {
            return cmp_key(key, last).is_le().then_some(Some(*handle));
        }
        let is_here = self.after.is_none_or(|a| cmp_key(a, key).is_lt());
        is_here.then_some(None)
    }
}

impl<'a> Filters<'a> {
    pub(crate) fn new(sec: SectionView<'a>) -> Self {
        Self { sec, last: None }
    }

    #[inline]
    pub(crate) fn find(&mut self, key: &[u8]) -> Result<Option<Handle>> {
        if let Some(known) = self.last.as_ref().and_then(|l| l.of(key)) {
            return Ok(known);
        }
        let (sec, mut lo, mut hi) = (self.sec, 0, self.sec.nfil);
        while lo < hi {
            let mid = (lo + hi) / 2;
            match cmp_key(sec.filter(mid)?.1, key) {
                Ordering::Less => lo = mid + 1,
                _ => hi = mid,
            }
        }
        let after = lo.checked_sub(1).map(|i| sec.filter(i)).transpose()?;
        let after = after.map(|(_, last, _)| last);
        let own = (lo < sec.nfil).then(|| sec.filter(lo)).transpose()?;
        let found = Filter { after, own };
        let handle = found.of(key).flatten();
        self.last = Some(found);
        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::section::page;
    use crate::section::tests::section;

    /// Every order of keys in, between and outside the partitions gets the answers of single searches.
    #[test]
    fn a_key_near_the_last_one_gets_its_own_answer() {
        let mut plain = Vec::new();
        section().encode(&mut plain);
        let page = page(plain, 100, 140).unwrap();
        let sec = SectionView::parse(&page).unwrap();
        let keys: Vec<Vec<u8>> = (b'a'..=b'z')
            .flat_map(|c| [vec![c], vec![c, 0], vec![c, b'm']])
            .collect();
        let mut filters = Filters::new(sec);
        for a in &keys {
            for b in &keys {
                for key in [a, b] {
                    assert_eq!(filters.find(key).unwrap(), sec.find_filter(key).unwrap());
                }
            }
        }
    }
}

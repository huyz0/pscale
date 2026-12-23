//! An object with some of its fields only, from bytes that nobody checked.

use std::cmp::Ordering;

use crate::row::room;

use super::{JsonbRef, KIND_SHIFT, MAX_BYTES, Shape, Tag, key_order, trailer};

/// The most fields taken of an object.
pub(crate) const MOST: usize = 16;

impl<'a> JsonbRef<'a> {
    /// Appends the object with those of its fields that `keys`, at most [`MOST`] in an object's order, name.
    /// `None`, with anything appended, if one it looks at cannot be. The values are for the caller to check.
    pub(crate) fn pick<'k>(
        &self,
        keys: impl Iterator<Item = &'k [u8]>,
        out: &mut Vec<u8>,
    ) -> Option<()> {
        let mut found = [(&[][..], &[][..], 0); MOST];
        let (mut n, mut from) = (0, 0);
        for key in keys {
            let mut to = self.len;
            while from < to {
                let mid = (from + to) / 2;
                let (_, there) = self.part(mid)?;
                match key_order(there, key) {
                    Ordering::Less => from = mid + 1,
                    Ordering::Greater => to = mid,
                    Ordering::Equal => {
                        let (entry, value) = self.part(self.len + mid)?;
                        *found.get_mut(n)? = (there, value, entry >> KIND_SHIFT);
                        n += 1;
                        from = mid + 1;
                        break;
                    }
                }
            }
        }
        let found = &found[..n];
        let bytes: usize = found.iter().map(|(k, v, _)| k.len() + v.len() + 8).sum();
        if bytes > MAX_BYTES {
            // Its values lie over each other.
            return None;
        }
        room(out, bytes + 4);
        found.iter().for_each(|(k, ..)| out.extend_from_slice(k));
        found.iter().for_each(|(_, v, _)| out.extend_from_slice(v));
        let mut end = 0;
        let mut close = |len: usize, tag: u32| {
            end += len as u32;
            out.extend_from_slice(&(end | tag << KIND_SHIFT).to_le_bytes());
        };
        found
            .iter()
            .for_each(|(k, ..)| close(k.len(), Tag::String as u32));
        found.iter().for_each(|(_, v, tag)| close(v.len(), *tag));
        out.extend_from_slice(&trailer(Shape::Object, n));
        Some(())
    }

    /// Entry `i` and its bytes, if they are there.
    #[inline]
    fn part(&self, i: usize) -> Option<(u32, &'a [u8])> {
        let entry = self.entry(i);
        let bytes = self.data.get(self.start(i)..entry as usize & MAX_BYTES)?;
        Some((entry, bytes))
    }
}

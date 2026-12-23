//! Whether stored bytes are a document.

use super::{JsonbRef, MAX_BYTES, MAX_DEPTH, Shape, Tag, number};
use crate::types::packed::le;

/// How many containers in one another are looked into by a call each.
const CALLS: usize = 64;

/// Whether all of `b` is ASCII; most strings of a document are short, and not worth a call.
#[inline]
fn is_ascii(b: &[u8]) -> bool {
    let n = b.len();
    match n {
        0 => true,
        1..=3 => (b[0] | b[n / 2] | b[n - 1]) < 0x80,
        4..=7 => {
            let (a, z) = (
                u32::from_le_bytes(le(b)),
                u32::from_le_bytes(le(&b[n - 4..])),
            );
            (a | z) & 0x8080_8080 == 0
        }
        8..=16 => {
            let (a, z) = (
                u64::from_le_bytes(le(b)),
                u64::from_le_bytes(le(&b[n - 8..])),
            );
            (a | z) & 0x8080_8080_8080_8080 == 0
        }
        _ => b.is_ascii(),
    }
}

#[inline]
fn is_text(b: &[u8]) -> bool {
    is_ascii(b) || std::str::from_utf8(b).is_ok()
}

impl<'a> JsonbRef<'a> {
    /// The document that stored bytes hold, if every part of it can be read:
    /// a number may still be packed longer than this crate packs it.
    pub fn checked(b: &'a [u8]) -> Option<JsonbRef<'a>> {
        let root = JsonbRef::new(b)?;
        // The containers not looked into yet, with how deep each is.
        let mut left = Vec::new();
        root.check(1, &mut left)?;
        while let Some((b, depth)) = left.pop() {
            let inner = JsonbRef::new(b).filter(|c| c.shape != Shape::Scalar)?;
            inner.check(depth, &mut left)?;
        }
        Some(root)
    }

    fn check(&self, depth: usize, left: &mut Vec<(&'a [u8], usize)>) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        let ends = self.ends.as_chunks::<4>().0;
        let (keys, values) = ends.split_at(match self.shape {
            Shape::Object => self.len,
            _ => 0,
        });
        let mut from = self.keys(keys)?;
        for e in values {
            let entry = u32::from_le_bytes(*e);
            let to = entry as usize & MAX_BYTES;
            let (tag, b) = (Tag::of(entry)?, self.data.get(from..to)?);
            from = to;
            let whole = match tag {
                Tag::Null | Tag::True | Tag::False => b.is_empty(),
                Tag::String => is_text(b),
                Tag::Container if !depth.is_multiple_of(CALLS) => {
                    let inner = JsonbRef::new(b).filter(|c| c.shape != Shape::Scalar)?;
                    inner.check(depth + 1, left)?;
                    self.shape != Shape::Scalar
                }
                Tag::Container => {
                    left.push((b, depth + 1));
                    self.shape != Shape::Scalar
                }
                _ => number::is_whole(tag, b),
            };
            whole.then_some(())?;
        }
        (from == self.data.len()).then_some(())
    }

    /// Where the keys that end at `ends` do, if they are texts in the order of an object's.
    #[inline]
    fn keys(&self, ends: &[[u8; 4]]) -> Option<usize> {
        // The key before, which the first follows whatever it is.
        let (mut before, mut from) = (0, 0);
        for (i, e) in ends.iter().enumerate() {
            let entry = u32::from_le_bytes(*e);
            let to = entry as usize & MAX_BYTES;
            if Tag::of(entry) != Some(Tag::String) || to < from {
                return None;
            }
            // The longer goes behind the shorter.
            if to - from <= from - before && i > 0 {
                let (last, key) = (self.data.get(before..from)?, self.data.get(from..to)?);
                if key.len() < last.len() || key <= last {
                    return None;
                }
            }
            (before, from) = (from, to);
        }
        // All at once, unless a character in them is not ASCII.
        if !self.data.get(..from)?.is_ascii() {
            let mut from = 0;
            for e in ends {
                let to = u32::from_le_bytes(*e) as usize & MAX_BYTES;
                std::str::from_utf8(&self.data[from..to]).ok()?;
                from = to;
            }
        }
        Some(from)
    }
}

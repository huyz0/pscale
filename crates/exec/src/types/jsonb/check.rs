//! Whether stored bytes are a document.

use super::{JsonbRef, MAX_BYTES, MAX_DEPTH, Shape, Tag, key_order, number};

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
        let keys = match self.shape {
            Shape::Object => self.len,
            _ => 0,
        };
        let (mut from, mut last) = (0, &[][..]);
        for (i, e) in self.ends.as_chunks::<4>().0.iter().enumerate() {
            let entry = u32::from_le_bytes(*e);
            let to = entry as usize & MAX_BYTES;
            let (tag, b) = (Tag::of(entry)?, self.data.get(from..to)?);
            from = to;
            let whole = match tag {
                Tag::Null | Tag::True | Tag::False => b.is_empty(),
                Tag::String => b.is_ascii() || std::str::from_utf8(b).is_ok(),
                Tag::Container => {
                    left.push((b, depth + 1));
                    self.shape != Shape::Scalar
                }
                _ => number::is_whole(tag, b),
            };
            if i < keys {
                let after = i == 0 || key_order(last, b).is_lt();
                if tag != Tag::String || !after {
                    return None;
                }
                last = b;
            }
            whole.then_some(())?;
        }
        (from == self.data.len()).then_some(())
    }
}

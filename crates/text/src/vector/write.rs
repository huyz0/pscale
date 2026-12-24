//! Writes a vector, lexeme by lexeme.

use super::{MAX_BYTES, Place, Places, too_long};
use crate::refused::Refused;

/// Appends a vector to `out`. The lexemes come in order, each once.
pub(crate) struct Writer<'a> {
    out: &'a mut Vec<u8>,
    /// Where the vector starts.
    start: usize,
    /// How many entries there is room for.
    room: usize,
    count: usize,
}

impl<'a> Writer<'a> {
    /// For at most `room` lexemes, and about `bytes` of these and their places.
    pub fn new(out: &'a mut Vec<u8>, room: usize, bytes: usize) -> Self {
        let start = out.len();
        out.reserve(4 + 4 * room + bytes);
        out.resize(start + 4 + 4 * room, 0);
        Self {
            out,
            start,
            room,
            count: 0,
        }
    }

    fn data(&self) -> usize {
        self.start + 4 + 4 * self.room
    }

    /// A lexeme and its places.
    #[inline]
    pub fn push(&mut self, lexeme: &[u8], places: impl IntoIterator<Item = Place>) {
        let data = self.data();
        let at = self.out.len() - data;
        self.out.extend_from_slice(lexeme);
        let end = self.out.len();
        let mut places = places.into_iter().peekable();
        let has = places.peek().is_some();
        if has {
            // An odd end is filled up; the count comes later.
            let counted = data + (end - data).next_multiple_of(2);
            self.out.resize(counted + 2, 0);
            self.out
                .extend(places.flat_map(|place| place.0.to_le_bytes()));
            let count = (self.out.len() - counted - 2) / 2;
            // A lexeme has at most 256.
            self.out[counted..counted + 2].copy_from_slice(&(count as u16).to_le_bytes());
        }
        self.entry(at, lexeme.len(), has);
    }

    /// A lexeme and its places as they are.
    #[inline]
    pub fn copy(&mut self, lexeme: &[u8], places: Places<'_>) {
        self.join(lexeme, places, []);
    }

    /// The same and more places after them. There are some, or none of either.
    #[inline]
    pub fn join(
        &mut self,
        lexeme: &[u8],
        places: Places<'_>,
        more: impl IntoIterator<Item = Place>,
    ) {
        let data = self.data();
        let (at, has) = (self.out.len() - data, !places.is_empty());
        self.out.extend_from_slice(lexeme);
        if has {
            if (self.out.len() - data) % 2 == 1 {
                self.out.push(0);
            }
            // A lexeme has at most 256.
            let counted = self.out.len();
            let mut count = places.len() as u16;
            self.out.extend_from_slice(&count.to_le_bytes());
            self.out.extend_from_slice(places.0.as_flattened());
            for place in more {
                self.out.extend_from_slice(&place.stored());
                count += 1;
            }
            self.out[counted..counted + 2].copy_from_slice(&count.to_le_bytes());
        }
        self.entry(at, lexeme.len(), has);
    }

    #[inline]
    fn entry(&mut self, at: usize, len: usize, has: bool) {
        // What does not fit is found at the end.
        let entry = (at as u32) << 12 | (len as u32) << 1 | u32::from(has);
        let slot = self.start + 4 + 4 * self.count;
        self.out[slot..slot + 4].copy_from_slice(&entry.to_le_bytes());
        self.count += 1;
    }

    /// Ends the vector. One that is too long is taken back.
    pub fn finish(self) -> Result<(), Refused> {
        let data = self.data();
        let bytes = self.out.len() - data;
        if bytes > MAX_BYTES {
            self.out.truncate(self.start);
            return Err(too_long(bytes));
        }
        if self.count < self.room {
            let to = self.start + 4 + 4 * self.count;
            self.out.copy_within(data.., to);
            self.out.truncate(to + bytes);
        }
        let count = self.count as u32;
        self.out[self.start..self.start + 4].copy_from_slice(&count.to_le_bytes());
        Ok(())
    }
}

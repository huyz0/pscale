//! Bytes copied without a call: [`Slack`], and the two parts of a [`Key`].

/// How many bytes [`Slack`] copies at once, and zeros behind a cursor's key.
pub(super) const SLACK: usize = 32;

/// Bytes with others behind them that may be read as well, so that a few are copied as one or two
/// whole registers rather than by a call.
#[derive(Clone, Copy, Debug)]
pub struct Slack<'a> {
    /// The bytes and what lies behind them.
    bytes: &'a [u8],
    len: usize,
}

impl<'a> Slack<'a> {
    /// The first `len` of `bytes`.
    ///
    /// # Panics
    ///
    /// If there are not as many.
    #[inline]
    pub fn new(bytes: &'a [u8], len: usize) -> Self {
        assert!(len <= bytes.len());
        Slack { bytes, len }
    }

    /// Appends them to `out`.
    #[inline]
    pub fn append_to(self, out: &mut Vec<u8>) {
        let end = out.len() + self.len;
        match self.bytes.first_chunk::<SLACK>() {
            Some(whole) if self.len <= SLACK => {
                out.extend_from_slice(whole);
                out.truncate(end);
            }
            _ => out.extend_from_slice(self.get()),
        }
    }

    /// The bytes themselves.
    #[inline]
    pub fn get(self) -> &'a [u8] {
        &self.bytes[..self.len]
    }
}

/// A row's key in two parts, one behind the other: what it has of the keys before it, and what its
/// own entry stores. Put together in a buffer and copied from there right away, it would be read
/// in larger pieces than it was written in, and such a load waits until the stores before it are in
/// the cache: about as long as the rest of a row takes.
#[derive(Clone, Copy, Debug)]
pub struct Key<'a> {
    pub(super) head: Slack<'a>,
    pub(super) tail: Slack<'a>,
}

impl<'a> Key<'a> {
    /// A key that lies in one piece.
    #[inline]
    pub fn whole(key: &'a [u8]) -> Self {
        Key {
            head: Slack::new(&[], 0),
            tail: Slack::new(key, key.len()),
        }
    }

    /// Appends it to `out`.
    #[inline]
    pub fn append_to(self, out: &mut Vec<u8>) {
        self.head.append_to(out);
        self.tail.append_to(out);
    }

    /// A copy of it.
    pub fn to_vec(self) -> Vec<u8> {
        [self.head.get(), self.tail.get()].concat()
    }
}

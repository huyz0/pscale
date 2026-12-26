//! Validity bitmaps for columns.

/// A validity bitmap, least significant bit first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bitmap {
    words: Vec<u64>,
    len: usize,
}

impl Bitmap {
    /// `len` bits, all set.
    pub fn all_set(len: usize) -> Bitmap {
        let mut words = vec![u64::MAX; len.div_ceil(64)];
        if !len.is_multiple_of(64)
            && let Some(last) = words.last_mut()
        {
            *last = (1u64 << (len % 64)) - 1;
        }
        Bitmap { words, len }
    }

    /// `len` bits, all clear.
    pub fn all_clear(len: usize) -> Bitmap {
        Bitmap {
            words: vec![0; len.div_ceil(64)],
            len,
        }
    }

    /// The first `len` bits of `words`.
    pub fn of_words(words: impl Iterator<Item = u64>, len: usize) -> Bitmap {
        let mut words: Vec<u64> = words.take(len.div_ceil(64)).collect();
        words.resize(len.div_ceil(64), 0);
        if !len.is_multiple_of(64)
            && let Some(last) = words.last_mut()
        {
            *last &= (1u64 << (len % 64)) - 1;
        }
        Bitmap { words, len }
    }

    /// The number of bits.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there are no bits.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bit `i`.
    #[inline]
    pub fn get(&self, i: usize) -> bool {
        debug_assert!(i < self.len);
        (self.words[i / 64] >> (i % 64)) & 1 == 1
    }

    /// Sets bit `i` to `v`.
    #[inline]
    pub fn set(&mut self, i: usize, v: bool) {
        debug_assert!(i < self.len);
        let w = &mut self.words[i / 64];
        let m = 1u64 << (i % 64);
        if v {
            *w |= m;
        } else {
            *w &= !m;
        }
    }

    /// Appends a bit.
    pub fn push(&mut self, v: bool) {
        if self.len.is_multiple_of(64) {
            self.words.push(0);
        }
        self.len += 1;
        self.set(self.len - 1, v);
    }

    /// The words, the last one's unused high bits clear.
    pub fn words(&self) -> &[u64] {
        &self.words
    }

    /// Clears every bit clear in `other` (both the same length).
    pub fn and_with(&mut self, other: &Bitmap) {
        debug_assert_eq!(self.len, other.len);
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            *a &= *b;
        }
    }

    /// Whether every bit is set.
    pub fn all(&self) -> bool {
        self.count_ones() == self.len
    }

    /// The number of set bits.
    pub fn count_ones(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// Grows it to `len` bits, the new ones set, a word at a time.
    pub fn extend_set(&mut self, len: usize) {
        if len <= self.len {
            return;
        }
        self.words.resize(len.div_ceil(64), 0);
        let mut i = self.len;
        // The rest of a partial last word, whose unused bits are clear.
        if !i.is_multiple_of(64) {
            let upto = len.min(i - i % 64 + 64);
            self.words[i / 64] |= mask(i % 64, upto - (i - i % 64));
            i = upto;
        }
        while i + 64 <= len {
            self.words[i / 64] = u64::MAX;
            i += 64;
        }
        if i < len {
            self.words[i / 64] = mask(0, len - i);
        }
        self.len = len;
    }

    /// Heap bytes held: the words' capacity.
    pub fn heap_bytes(&self) -> usize {
        self.words.capacity() * 8
    }

    /// The bytes `make_room(bits, len, add)` takes: words for `len + add`
    /// bits past those held, at least doubling.
    pub fn room_bytes(bits: Option<&Bitmap>, len: usize, add: usize) -> usize {
        let cap = bits.map_or(0, |b| b.words.capacity());
        let need = (len + add).div_ceil(64);
        if need <= cap {
            0
        } else {
            (need.max(2 * cap) - cap) * 8
        }
    }

    /// Room for `add` more bits, so pushing them allocates nothing; with
    /// no bitmap yet, one over `len` set bits.
    pub fn make_room(bits: &mut Option<Bitmap>, len: usize, add: usize) {
        let cap = bits.as_ref().map_or(0, |b| b.words.capacity());
        let target = cap + Bitmap::room_bytes(bits.as_ref(), len, add) / 8;
        let b = bits.get_or_insert_with(|| {
            let mut b = Bitmap {
                words: Vec::with_capacity(target),
                len: 0,
            };
            b.extend_set(len);
            b
        });
        b.words.reserve_exact(target - b.words.len());
    }

    /// Replaces its bits, keeping the allocation, a word at a time.
    pub fn refill(&mut self, bits: impl Iterator<Item = bool>) {
        self.clear();
        let (mut word, mut len) = (0u64, 0);
        for b in bits {
            word |= u64::from(b) << (len % 64);
            len += 1;
            if len % 64 == 0 {
                self.words.push(word);
                word = 0;
            }
        }
        if len % 64 != 0 {
            self.words.push(word);
        }
        self.len = len;
    }

    /// Drops all bits but the first `len`.
    pub fn truncate(&mut self, len: usize) {
        if len < self.len {
            self.words.truncate(len.div_ceil(64));
            if !len.is_multiple_of(64) {
                self.words[len / 64] &= mask(0, len % 64);
            }
            self.len = len;
        }
    }

    /// Empties it, keeping the allocation.
    pub fn clear(&mut self) {
        self.words.clear();
        self.len = 0;
    }
}

/// Bits `from..to` of a word set (`to` ≤ 64).
fn mask(from: usize, to: usize) -> u64 {
    let high = if to == 64 { u64::MAX } else { (1u64 << to) - 1 };
    high & !((1u64 << from) - 1)
}

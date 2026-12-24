//! What the stemmers stand on: a word that is changed in place, a cursor in
//! it, and the tests and changes Snowball's language is made of.
//!
//! Positions are bytes. `limit_backward..limit` is the part an algorithm looks
//! at, `bra..ket` the part it is about to replace.
//!
//! For some words an algorithm loses its place: a position it kept is past the
//! end of what is left. Postgres's Snowball looks for that before each change,
//! ends there, and the word stays as it is by then. So does this, and no test
//! or step reads outside of the word.

#[cfg(test)]
mod tests;

/// A word being stemmed.
pub(super) struct Env<'a> {
    word: &'a mut Vec<u8>,
    pub cursor: i32,
    pub limit: i32,
    pub limit_backward: i32,
    pub bra: i32,
    pub ket: i32,
    /// It lost its place, and changes nothing more.
    pub lost: bool,
}

/// An entry of a table of endings (or beginnings), which is sorted.
pub(super) struct Among<C: 'static> {
    word: &'static [u8],
    /// The longest other entry this one starts with, or -1.
    shorter: i16,
    result: i16,
    /// What must also hold.
    test: Option<fn(&mut Env<'_>, &mut C) -> bool>,
}

/// An entry of a table.
pub(super) const fn w<C>(word: &'static str, shorter: i16, result: i16) -> Among<C> {
    Among {
        word: word.as_bytes(),
        shorter,
        result,
        test: None,
    }
}

/// An entry that counts only if `test` holds too.
pub(super) const fn tested<C>(
    word: &'static str,
    shorter: i16,
    result: i16,
    test: fn(&mut Env<'_>, &mut C) -> bool,
) -> Among<C> {
    Among {
        word: word.as_bytes(),
        shorter,
        result,
        test: Some(test),
    }
}

/// A table, with the two bytes its entries begin and end with: most words have
/// none of a table's endings, and that shows by one look.
pub(super) struct Table<C: 'static> {
    entries: &'static [Among<C>],
    begins: [Bytes; 2],
    ends: [Bytes; 2],
}

impl<C> Table<C> {
    pub const fn new(entries: &'static [Among<C>]) -> Self {
        let mut begins = [Bytes([0; 4]), Bytes([0; 4])];
        let mut ends = [Bytes([0; 4]), Bytes([0; 4])];
        let mut n = 0;
        while n < entries.len() {
            let word = entries[n].word;
            let mut at = 0;
            while at < 2 {
                if at < word.len() {
                    begins[at].add(word[at]);
                    ends[at].add(word[word.len() - 1 - at]);
                } else {
                    // This entry does not ask for so many.
                    begins[at] = Bytes([!0; 4]);
                    ends[at] = Bytes([!0; 4]);
                }
                at += 1;
            }
            n += 1;
        }
        Self {
            entries,
            begins,
            ends,
        }
    }
}

/// Whether a word with these two bytes may have an entry of the table.
#[inline(always)]
fn may(sets: &[Bytes; 2], first: Option<u8>, second: Option<u8>) -> bool {
    sets[0].has(first) && sets[1].has(second)
}

/// A set of bytes.
#[derive(Clone, Copy)]
struct Bytes([u64; 4]);

impl Bytes {
    const fn add(&mut self, b: u8) {
        self.0[(b >> 6) as usize] |= 1 << (b & 63);
    }

    /// Whether `b` is in it; without a byte, whether none is needed.
    #[inline(always)]
    fn has(self, b: Option<u8>) -> bool {
        // No word has the byte 0.
        let b = b.unwrap_or(0);
        self.0[usize::from(b >> 6)] >> (b & 63) & 1 != 0
    }
}

/// A character set aside, or none.
#[derive(Clone, Copy, Default)]
pub(super) struct Kept {
    bytes: [u8; 4],
    len: u8,
}

impl Kept {
    pub fn is_empty(self) -> bool {
        self.len == 0
    }
}

impl AsRef<[u8]> for Kept {
    fn as_ref(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }
}

/// Whether a character may start with this byte.
fn starts(byte: u8) -> bool {
    byte & 0xC0 != 0x80
}

impl<'a> Env<'a> {
    pub fn new(word: &'a mut Vec<u8>) -> Self {
        let limit = word.len() as i32;
        Self {
            word,
            cursor: 0,
            limit,
            limit_backward: 0,
            bra: 0,
            ket: limit,
            lost: false,
        }
    }

    /// The characters of the whole word.
    pub fn chars(&self) -> i32 {
        self.word.iter().filter(|b| starts(**b)).count() as i32
    }

    /// Whether a character starts at `at`, or nothing is there.
    #[inline]
    fn starts(&self, at: i32) -> bool {
        self.word.get(at as usize).is_none_or(|b| starts(*b))
    }

    /// What is from `from` to `to`: nothing where that is not in the word.
    #[inline(always)]
    fn part(&self, from: i32, to: i32) -> &[u8] {
        self.word
            .get(from as usize..to as usize)
            .unwrap_or_default()
    }

    /// The position after the character at `at`.
    #[inline]
    fn after(&self, at: i32) -> i32 {
        let mut at = at + 1;
        while at < self.limit && !self.starts(at) {
            at += 1;
        }
        at
    }

    /// The position of the character before `at`.
    #[inline]
    fn before(&self, at: i32) -> i32 {
        let mut at = at - 1;
        while at > self.limit_backward && !self.starts(at) {
            at -= 1;
        }
        at
    }

    /// The character from `from` to `to`.
    #[inline]
    fn code(&self, from: i32, to: i32) -> u32 {
        let bytes = self.part(from, to);
        let Some((first, more)) = bytes.split_first() else {
            return 0;
        };
        let first = u32::from(first & (0x7F >> bytes.len()));
        more.iter().fold(first, |c, b| c << 6 | u32::from(b & 0x3F))
    }

    pub fn next_char(&mut self) {
        self.cursor = self.after(self.cursor);
    }

    pub fn previous_char(&mut self) {
        self.cursor = self.before(self.cursor);
    }

    /// Goes `n` characters on, if there are as many.
    pub fn hop(&mut self, n: i32) -> bool {
        let mut at = self.cursor;
        for _ in 0..n {
            if at >= self.limit {
                return false;
            }
            at = self.after(at);
        }
        self.cursor = at;
        true
    }

    /// Goes `n` characters back, if there are as many.
    pub fn hop_back(&mut self, n: i32) -> bool {
        let mut at = self.cursor;
        for _ in 0..n {
            if at <= self.limit_backward {
                return false;
            }
            at = self.before(at);
        }
        self.cursor = at;
        true
    }

    /// Steps over `s`, if it is next.
    #[inline]
    pub fn eq_s(&mut self, s: impl AsRef<[u8]>) -> bool {
        let s = s.as_ref();
        let is = self.part(self.cursor, self.limit).starts_with(s);
        if is {
            self.cursor += s.len() as i32;
        }
        is
    }

    /// Steps back over `s`, if it is what comes before.
    #[inline]
    pub fn eq_s_b(&mut self, s: impl AsRef<[u8]>) -> bool {
        let s = s.as_ref();
        let is = self.part(self.limit_backward, self.cursor).ends_with(s);
        if is {
            self.cursor -= s.len() as i32;
        }
        is
    }

    /// The end of the character at `at`, and the character.
    #[inline(never)]
    fn wide(&self, at: i32) -> (i32, u32) {
        let to = self.after(at);
        (to, self.code(at, to))
    }

    /// The begin of the character before `at`, and the character.
    #[inline(never)]
    fn wide_back(&self, at: i32) -> (i32, u32) {
        let to = self.before(at);
        (to, self.code(to, at))
    }

    /// Steps over the next character if its being in `set` is `wanted`.
    #[inline(always)]
    fn step(&mut self, set: &[u8], min: u32, max: u32, wanted: bool) -> bool {
        if self.cursor >= self.limit {
            return false;
        }
        let Some(&first) = self.word.get(self.cursor as usize) else {
            return false;
        };
        let (to, code) = if first < 0x80 {
            (self.cursor + 1, u32::from(first))
        } else {
            self.wide(self.cursor)
        };
        let is = holds(set, min, max, code) == wanted;
        if is {
            self.cursor = to;
        }
        is
    }

    /// Steps back over the character before, likewise.
    #[inline(always)]
    fn step_back(&mut self, set: &[u8], min: u32, max: u32, wanted: bool) -> bool {
        if self.cursor <= self.limit_backward {
            return false;
        }
        let Some(&last) = self.word.get((self.cursor - 1) as usize) else {
            return false;
        };
        let (to, code) = if last < 0x80 {
            (self.cursor - 1, u32::from(last))
        } else {
            self.wide_back(self.cursor)
        };
        let is = holds(set, min, max, code) == wanted;
        if is {
            self.cursor = to;
        }
        is
    }

    #[inline]
    pub fn in_grouping(&mut self, set: &[u8], min: u32, max: u32) -> bool {
        self.step(set, min, max, true)
    }

    #[inline]
    pub fn out_grouping(&mut self, set: &[u8], min: u32, max: u32) -> bool {
        self.step(set, min, max, false)
    }

    #[inline]
    pub fn in_grouping_b(&mut self, set: &[u8], min: u32, max: u32) -> bool {
        self.step_back(set, min, max, true)
    }

    #[inline]
    pub fn out_grouping_b(&mut self, set: &[u8], min: u32, max: u32) -> bool {
        self.step_back(set, min, max, false)
    }

    /// Puts `s` in place of `bra..ket`, and gives by how much the word grew.
    fn replace(&mut self, bra: i32, ket: i32, s: &[u8]) -> i32 {
        self.lost |= bra < 0 || bra > ket || ket > self.limit;
        if self.lost {
            return 0;
        }
        let grown = s.len() as i32 - (ket - bra);
        let old = self.word.len();
        if grown > 0 {
            self.word.resize(old + grown as usize, 0);
        }
        self.word
            .copy_within(ket as usize..old, (ket + grown) as usize);
        self.word.truncate((old as i32 + grown) as usize);
        self.word[bra as usize..bra as usize + s.len()].copy_from_slice(s);
        self.limit += grown;
        if self.cursor >= ket {
            self.cursor += grown;
        } else if self.cursor > bra {
            self.cursor = bra;
        }
        grown
    }

    pub fn slice_from(&mut self, s: &str) {
        self.replace(self.bra, self.ket, s.as_bytes());
    }

    pub fn slice_del(&mut self) {
        self.replace(self.bra, self.ket, b"");
    }

    /// Puts `s` in place of `bra..ket`; the slice moves with its text.
    pub fn insert(&mut self, bra: i32, ket: i32, s: impl AsRef<[u8]>) {
        let grown = self.replace(bra, ket, s.as_ref());
        if bra <= self.bra {
            self.bra += grown;
        }
        if bra <= self.ket {
            self.ket += grown;
        }
    }

    /// The slice, which is a character.
    pub fn slice_to(&self) -> Kept {
        let mut kept = Kept::default();
        for (to, from) in kept.bytes.iter_mut().zip(self.part(self.bra, self.ket)) {
            *to = *from;
            kept.len += 1;
        }
        kept
    }

    /// Steps over the longest entry that comes next and whose test holds, and
    /// gives its result, or 0.
    #[inline]
    pub fn find_among<C>(&mut self, table: &Table<C>, context: &mut C) -> i32 {
        let from = self.cursor;
        let rest = self.part(from, self.limit);
        if !may(&table.begins, rest.first().copied(), rest.get(1).copied()) {
            return 0;
        }
        let table = table.entries;
        let found = search(table, |n| rest.get(n).copied(), |word, n| word[n]);
        self.choose(table, found, context, |len| from + len)
    }

    /// The same for what comes before the cursor.
    #[inline]
    pub fn find_among_b<C>(&mut self, table: &Table<C>, context: &mut C) -> i32 {
        let from = self.cursor;
        let rest = self.part(self.limit_backward, from);
        let second = rest.len().checked_sub(2).map(|at| rest[at]);
        if !may(&table.ends, rest.last().copied(), second) {
            return 0;
        }
        let table = table.entries;
        let found = search(
            table,
            |n| rest.len().checked_sub(n + 1).map(|i| rest[i]),
            |word, n| word[word.len() - 1 - n],
        );
        self.choose(table, found, context, |len| from - len)
    }

    fn choose<C>(
        &mut self,
        table: &[Among<C>],
        (mut at, shared): (i16, usize),
        context: &mut C,
        past: impl Fn(i32) -> i32,
    ) -> i32 {
        while at >= 0 {
            let entry = &table[at as usize];
            if shared >= entry.word.len() {
                let to = past(entry.word.len() as i32);
                self.cursor = to;
                let holds = entry.test.is_none_or(|test| test(self, context));
                self.cursor = to;
                if holds {
                    return i32::from(entry.result);
                }
            }
            at = entry.shorter;
        }
        0
    }
}

#[inline(always)]
fn holds(set: &[u8], min: u32, max: u32, code: u32) -> bool {
    (min..=max).contains(&code) && {
        let n = code - min;
        set[(n >> 3) as usize] & (1 << (n & 7)) != 0
    }
}

/// The last entry not above the text, and how many bytes the two share.
/// `text` and `entry` give the nth byte in the direction of the search.
#[inline]
fn search<C>(
    table: &[Among<C>],
    text: impl Fn(usize) -> Option<u8>,
    entry: impl Fn(&[u8], usize) -> u8,
) -> (i16, usize) {
    // Entries before `low` are not above the text, entries from `high` are;
    // `shared` holds what the text shares with the ones next to them.
    let (mut low, mut high) = (0, table.len());
    let mut shared = (0, 0);
    while low < high {
        let middle = low + (high - low) / 2;
        let word = table[middle].word;
        let mut common = shared.0.min(shared.1);
        let above = loop {
            if common == word.len() {
                break false;
            }
            match text(common) {
                Some(b) if b == entry(word, common) => common += 1,
                Some(b) => break entry(word, common) > b,
                None => break true,
            }
        };
        if above {
            (high, shared.1) = (middle, common);
        } else {
            (low, shared.0) = (middle + 1, common);
        }
    }
    (low as i16 - 1, shared.0)
}

//! Sets of characters, and the classes a pattern's sets divide all
//! characters into. A character is any number up to [`MAX`]: a pattern may
//! name one that no text holds.

use std::collections::BTreeMap;

use crate::Error;

/// The highest character a pattern can name (`CHR_MAX`).
pub(crate) const MAX: u32 = 0x7FFF_FFFE;

/// A set of characters: ranges with both ends in it, in order, apart.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Set(Vec<(u32, u32)>);

impl Set {
    /// The set of these ranges.
    pub(crate) fn new(mut ranges: Vec<(u32, u32)>) -> Set {
        ranges.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
        for (from, to) in ranges {
            match out.last_mut() {
                Some(last) if from <= last.1.saturating_add(1) => last.1 = last.1.max(to),
                _ => out.push((from, to)),
            }
        }
        Set(out)
    }

    pub(crate) fn one(c: u32) -> Set {
        Set(vec![(c, c)])
    }

    /// Every character.
    pub(crate) fn all() -> Set {
        Set(vec![(0, MAX)])
    }

    /// Every character not in it.
    pub(crate) fn complement(&self) -> Set {
        let mut out = Vec::with_capacity(self.0.len() + 1);
        let mut next = 0;
        for &(from, to) in &self.0 {
            if from > next {
                out.push((next, from - 1));
            }
            next = to + 1;
        }
        if next <= MAX {
            out.push((next, MAX));
        }
        Set(out)
    }

    pub(crate) fn ranges(&self) -> &[(u32, u32)] {
        &self.0
    }

    /// The one character in it.
    pub(crate) fn only(&self) -> Option<u32> {
        match self.0[..] {
            [(a, b)] if a == b => Some(a),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, c: u32) -> bool {
        let after = self.0.partition_point(|r| r.0 <= c);
        after > 0 && c <= self.0[after - 1].1
    }
}

/// A set as ranges of classes, with both ends in it.
pub(crate) type ClassSet = Vec<(u16, u16)>;

/// The classes of characters: two in the same class are in the same of the
/// pattern's sets.
#[derive(Debug)]
pub(crate) struct Classes {
    /// Of each ASCII character.
    pub(crate) ascii: [u16; 128],
    /// Of every other, if they are all in one.
    wide: Option<u16>,
    /// Where each run of characters of one class starts, and the class.
    runs: Vec<(u32, u16)>,
    pub(crate) count: usize,
}

/// The most classes a pattern may have (`MAX_COLOR`).
const MOST: usize = 32_767;

impl Classes {
    /// The classes of `sets`, and each set as ranges of classes.
    pub(crate) fn new(
        sets: &[Set],
        halt: &dyn Fn() -> bool,
    ) -> Result<(Classes, Vec<ClassSet>), Error> {
        let mut starts: Vec<u32> = vec![0];
        for &(from, to) in sets.iter().flat_map(Set::ranges) {
            starts.extend([from, to + 1]);
        }
        starts.sort_unstable();
        starts.dedup();
        // The runs a range of characters is.
        let runs = |&(from, to): &(u32, u32)| {
            starts.partition_point(|&s| s < from)..starts.partition_point(|&s| s <= to)
        };
        // Each set splits the classes it cuts through; its complement cuts
        // through the same ones, so the smaller of the two does it.
        let mut class = vec![0u32; starts.len()];
        let mut count = 1u32;
        let mut smaller = Vec::with_capacity(sets.len());
        for set in sets {
            if halt() {
                return Err(Error::Stopped);
            }
            let size = set.ranges().iter().map(|r| runs(r).len()).sum::<usize>();
            let other = size * 2 > starts.len();
            let set = if other { set.complement() } else { set.clone() };
            let mut split = BTreeMap::new();
            for run in set.ranges().iter().flat_map(runs) {
                class[run] = *split.entry(class[run]).or_insert_with(|| {
                    count += 1;
                    count - 1
                });
            }
            smaller.push((set, other));
        }
        // Numbered in the order they first appear, so that a set is few
        // ranges of them.
        let mut number = BTreeMap::new();
        let mut numbered = Vec::with_capacity(starts.len());
        for (&start, class) in starts.iter().zip(&class) {
            let next = number.len();
            let n = *number.entry(*class).or_insert(next);
            if n >= MOST {
                return Err(Error::Colors);
            }
            numbered.push((start, n as u16));
        }
        let mut of_sets = Vec::with_capacity(sets.len());
        for (set, other) in &smaller {
            if halt() {
                return Err(Error::Stopped);
            }
            let classes = set.ranges().iter().flat_map(runs);
            let classes = classes.map(|r| numbered[r].1.into());
            let mut held = Set::new(classes.map(|c: u32| (c, c)).collect());
            if *other {
                held = held.complement();
            }
            // A complement has classes in it that there are not.
            let last = number.len() as u32 - 1;
            let held = held.0.into_iter().filter(|r| r.0 <= last);
            of_sets.push(held.map(|(a, b)| (a as u16, b.min(last) as u16)).collect());
        }
        let mut classes = Classes {
            ascii: [0; 128],
            wide: None,
            count: number.len(),
            runs: numbered,
        };
        classes.ascii = std::array::from_fn(|c| classes.find(c as u32));
        let first = classes.find(128);
        let mut later = classes.runs.iter().filter(|r| r.0 > 128);
        classes.wide = later.all(|r| r.1 == first).then_some(first);
        Ok((classes, of_sets))
    }

    fn find(&self, c: u32) -> u16 {
        self.runs[self.runs.partition_point(|r| r.0 <= c) - 1].1
    }

    /// The class of the character at `at`, and how many bytes it has.
    #[inline(always)]
    pub(crate) fn at(&self, text: &[u8], at: usize) -> (usize, usize) {
        let b = text[at];
        if b < 128 {
            return (self.ascii[usize::from(b)].into(), 1);
        }
        self.wide_at(text, at)
    }

    #[cold]
    fn wide_at(&self, text: &[u8], at: usize) -> (usize, usize) {
        match self.wide {
            Some(w) => (w.into(), width(text, at)),
            None => {
                let (c, n) = decode(text, at);
                (self.find(c).into(), n)
            }
        }
    }

    /// Bytes on the heap.
    pub(crate) fn size(&self) -> usize {
        size_of_val(&self.runs[..])
    }
}

/// The bytes of the character at `at`; the text is UTF-8.
#[inline]
pub(crate) fn width(text: &[u8], at: usize) -> usize {
    let n = match text[at] {
        0..=0xBF => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    };
    n.min(text.len() - at)
}

fn decode(text: &[u8], at: usize) -> (u32, usize) {
    let n = width(text, at);
    let first = u32::from(text[at]);
    let rest = &text[at + 1..at + n];
    let lead = match n {
        1 => first,
        _ => first & (0x7F >> n),
    };
    let c = rest.iter().fold(lead, |c, b| c << 6 | u32::from(b & 0x3F));
    (c, n)
}

/// Where the character before `at` starts.
#[inline]
pub(crate) fn before(text: &[u8], mut at: usize) -> usize {
    at -= 1;
    while at > 0 && text[at] & 0xC0 == 0x80 {
        at -= 1;
    }
    at
}

/// How many characters: the bytes that start one.
pub(crate) fn count(text: &[u8]) -> usize {
    text.iter().filter(|b| **b & 0xC0 != 0x80).count()
}

/// The classes `[:name:]` names (`classNames`), which `\d`, `\s` and `\w`
/// are among. Under the `C` locale only ASCII characters are in the ones
/// that a locale defines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Named {
    Alnum,
    Alpha,
    Ascii,
    Blank,
    Cntrl,
    Digit,
    Graph,
    Lower,
    Print,
    Punct,
    Space,
    Upper,
    Xdigit,
    Word,
}

impl Named {
    pub(crate) fn of(name: &[u32]) -> Option<Named> {
        const ALL: [(&str, Named); 14] = [
            ("alnum", Named::Alnum),
            ("alpha", Named::Alpha),
            ("ascii", Named::Ascii),
            ("blank", Named::Blank),
            ("cntrl", Named::Cntrl),
            ("digit", Named::Digit),
            ("graph", Named::Graph),
            ("lower", Named::Lower),
            ("print", Named::Print),
            ("punct", Named::Punct),
            ("space", Named::Space),
            ("upper", Named::Upper),
            ("xdigit", Named::Xdigit),
            ("word", Named::Word),
        ];
        ALL.iter().find(|(n, _)| is(name, n)).map(|(_, c)| *c)
    }

    /// Its characters; with `cases`, whatever their case is.
    pub(crate) fn ranges(self, cases: bool) -> &'static [(u32, u32)] {
        const DIGIT: (u32, u32) = (0x30, 0x39);
        const UPPER: (u32, u32) = (0x41, 0x5A);
        const LOWER: (u32, u32) = (0x61, 0x7A);
        match self {
            Named::Alnum => &[DIGIT, UPPER, LOWER],
            Named::Alpha => &[UPPER, LOWER],
            Named::Lower | Named::Upper if cases => &[UPPER, LOWER],
            Named::Lower => &[LOWER],
            Named::Upper => &[UPPER],
            Named::Ascii => &[(0, 0x7F)],
            Named::Blank => &[(0x09, 0x09), (0x20, 0x20)],
            Named::Cntrl => &[(0, 0x1F), (0x7F, 0x9F)],
            Named::Digit => &[DIGIT],
            Named::Graph => &[(0x21, 0x7E)],
            Named::Print => &[(0x20, 0x7E)],
            Named::Punct => &[(0x21, 0x2F), (0x3A, 0x40), (0x5B, 0x60), (0x7B, 0x7E)],
            Named::Space => &[(0x09, 0x0D), (0x20, 0x20)],
            Named::Xdigit => &[DIGIT, (0x41, 0x46), (0x61, 0x66)],
            Named::Word => &[DIGIT, UPPER, (0x5F, 0x5F), LOWER],
        }
    }
}

/// Whether the characters are those of `name`.
fn is(chars: &[u32], name: &str) -> bool {
    chars.len() == name.len() && name.bytes().zip(chars).all(|(b, c)| *c == u32::from(b))
}

/// The character `[.name.]` names: a character itself, or one of ASCII by
/// its name (`cnames`).
pub(crate) fn element(name: &[u32]) -> Option<u32> {
    if let [c] = name {
        return Some(*c);
    }
    let names = include_str!("names.txt").lines();
    let mut pairs = names.filter_map(|l| l.split_once(' '));
    pairs
        .find(|(_, n)| is(name, n))
        .and_then(|(code, _)| code.parse().ok())
}

/// The other case of an ASCII letter: under the `C` locale no other
/// character has one.
pub(crate) fn other_case(c: u32) -> Option<u32> {
    let ascii = u8::try_from(c).ok().filter(u8::is_ascii_alphabetic)?;
    Some((ascii ^ 0x20).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_joins_what_touches_and_a_complement_is_the_rest() {
        let s = Set::new(vec![(5, 7), (1, 2), (8, 9), (6, 6)]);
        assert_eq!(s.ranges(), [(1, 2), (5, 9)]);
        let c = s.complement();
        assert_eq!(c.ranges(), [(0, 0), (3, 4), (10, MAX)]);
        assert_eq!(c.complement(), s);
        assert_eq!(Set::all().complement(), Set::default());
        assert_eq!(Set::default().complement(), Set::all());
        for c in 0..12 {
            assert_eq!(s.contains(c), matches!(c, 1 | 2 | 5..=9), "{c}");
        }
        assert_eq!((Set::one(3).only(), s.only()), (Some(3), None));
    }

    #[test]
    fn characters_are_in_one_class_when_the_same_sets_hold_them() {
        let sets = [
            Set::new(vec![(97, 122)]),
            Set::one(98),
            Set::new(vec![(200, 300)]),
            Set::one(98).complement(),
        ];
        let (classes, of) = Classes::new(&sets, &|| false).unwrap();
        // The rest, letters but b, b, and 200 to 300.
        assert_eq!(classes.count, 4);
        for (set, ranges) in sets.iter().zip(&of) {
            for c in 0..400 {
                let class = classes.find(c);
                let held = ranges.iter().any(|r| (r.0..=r.1).contains(&class));
                assert_eq!(held, set.contains(c), "{c} in {set:?}");
            }
        }
        assert_eq!(classes.wide, None);
        assert_eq!(classes.at("é".as_bytes(), 0), (classes.find(233).into(), 2));
        let (narrow, _) = Classes::new(&sets[..2], &|| false).unwrap();
        assert_eq!(narrow.wide, Some(narrow.find(1000)));
        assert_eq!(narrow.at("€".as_bytes(), 0).1, 3);
    }

    #[test]
    fn more_classes_than_there_can_be_are_refused() {
        let sets: Vec<Set> = (0..MOST as u32).map(|i| Set::one(i * 2)).collect();
        assert!(Classes::new(&sets[..MOST - 1], &|| false).is_ok());
        assert_eq!(Classes::new(&sets, &|| false).err(), Some(Error::Colors));
    }

    #[test]
    fn characters_are_read_and_stepped_over_whole() {
        let text = "aé€😀".as_bytes();
        let mut at = 0;
        for c in "aé€😀".chars() {
            assert_eq!(decode(text, at), (c as u32, c.len_utf8()));
            at += c.len_utf8();
            assert_eq!(before(text, at), at - c.len_utf8());
        }
        assert_eq!(count(text), 4);
        // A character cut short is what is left of it.
        assert_eq!(width(&text[..2], 1), 1);
    }

    #[test]
    fn characters_have_names() {
        let named = |s: &str| element(&s.chars().map(u32::from).collect::<Vec<_>>());
        assert_eq!(named("x"), Some(120));
        assert_eq!(named("€"), Some(0x20AC));
        assert_eq!(named("NUL"), Some(0));
        assert_eq!(named("hyphen"), Some(45));
        assert_eq!(named("tilde"), Some(126));
        assert_eq!(named("DEL"), Some(127));
        assert_eq!((named("nope"), named("")), (None, None));
    }
}

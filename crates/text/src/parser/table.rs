//! The states' items, looked up: for each state and character the first item
//! that counts, worked out when this is compiled.

use super::states::{ITEMS, NEXT, Special, State, Test};

/// Characters of one class get the same answer from every test.
pub(super) const CLASSES: usize = 64;

/// The class of the end of the text.
const END: usize = 0;

static CLASS: [u8; 256] = {
    let mut classes = [0; 256];
    let mut known = END as u8;
    let mut b = 0;
    while b < 256 {
        let first = same_as(b as u8);
        if first as usize == b {
            known += 1;
            classes[b] = known;
        } else {
            classes[b] = classes[first as usize];
        }
        b += 1;
    }
    assert!((known as usize) < CLASSES);
    classes
};

/// The first character that no test tells from `b`.
pub(super) const fn same_as(b: u8) -> u8 {
    match b {
        b'D' | b'E' | b'X' | b'd' | b'e' | b'x' => b,
        b'A'..=b'F' | b'a'..=b'f' => b'A',
        b'A'..=b'Z' | b'a'..=b'z' => b'G',
        b'0'..=b'9' => b'0',
        b'\t'..=b'\r' => b'\t',
        0..b' ' | 0x7f => 0,
        0x80.. => 0x80,
        _ => b,
    }
}

/// What to do with a character in a state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Go {
    /// The state after it, if `item` is [`PLAIN`].
    pub then: State,
    /// The first item to ask, whose answer is yes unless it is asked of more
    /// than the character.
    pub item: u8,
}

/// The character is taken, and that is all.
pub(super) const PLAIN: u8 = u8::MAX;

type Table = [[Go; CLASSES]; ITEMS.len()];

/// Outside and inside of what is to be ignored.
pub(super) static GO: [Table; 2] = [table(false), table(true)];

/// What to do in `state` with `b`, or at the end of the text.
#[inline]
pub(super) fn go(ignore: bool, state: State, b: Option<u8>) -> Go {
    let class = b.map_or(END, |b| usize::from(CLASS[usize::from(b)]));
    GO[usize::from(ignore)][state as usize][class % CLASSES]
}

pub(super) const fn table(ignore: bool) -> Table {
    let mut table = [[Go {
        then: State::Base,
        item: 0,
    }; CLASSES]; ITEMS.len()];
    let mut state = 0;
    while state < ITEMS.len() {
        table[state][END] = find(state, None, ignore);
        let mut b = 0;
        while b < 256 {
            if same_as(b as u8) as usize == b {
                table[state][CLASS[b] as usize] = find(state, Some(b as u8), ignore);
            }
            b += 1;
        }
        state += 1;
    }
    table
}

/// The state of this number: every one is gone to from some other.
const fn numbered(state: usize) -> State {
    let mut from = 0;
    while from < ITEMS.len() {
        let mut n = 0;
        while n < ITEMS[from].len() {
            if ITEMS[from][n].then as usize == state {
                return ITEMS[from][n].then;
            }
            n += 1;
        }
        from += 1;
    }
    State::Same
}

const fn find(state: usize, b: Option<u8>, ignore: bool) -> Go {
    let items = ITEMS[state];
    let mut n = 0;
    while matches!(holds(items[n].test, b, ignore), Some(false)) {
        n += 1;
    }
    let item = &items[n];
    let plain = item.does == NEXT
        && item.kind.is_none()
        && matches!(item.special, Special::None)
        && b.is_some()
        && holds(item.test, b, ignore).is_some();
    let then = if matches!(item.then, State::Same) {
        numbered(state)
    } else {
        item.then
    };
    let plain = plain && !matches!(then, State::Same);
    Go {
        then,
        item: if plain { PLAIN } else { n as u8 },
    }
}

/// The answer to a test, unless it depends on more than the character.
pub(super) const fn holds(test: Test, b: Option<u8>, ignore: bool) -> Option<bool> {
    match test {
        Test::StopHost => return None,
        Test::Ignore => return Some(ignore),
        _ => {}
    }
    let Some(b) = b else {
        // What is asked of a character is not so where there is none, but for these.
        return Some(matches!(test, Test::End | Test::Any | Test::NotAlnum));
    };
    Some(match test {
        Test::End => false,
        Test::Is(c) => b == c,
        Test::Letter => b.is_ascii_alphabetic(),
        Test::Alpha => b.is_ascii_alphabetic() || !b.is_ascii(),
        Test::Digit => b.is_ascii_digit(),
        Test::Alnum => b.is_ascii_alphanumeric() || !b.is_ascii(),
        Test::NotAlnum => !(b.is_ascii_alphanumeric() || !b.is_ascii()),
        Test::Hex => b.is_ascii_hexdigit(),
        Test::Space => matches!(b, b' ' | b'\t'..=b'\r'),
        Test::UrlChar => {
            b.is_ascii_graphic()
                && !matches!(b, b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{'..=b'}')
        }
        Test::Any => true,
        Test::Ignore | Test::StopHost | Test::Host | Test::UrlPath => return None,
    })
}

//! `tsquery`: words, and the operators between them.
//!
//! A value is the count of its items, four bytes; the items, eight bytes each;
//! and the words, one after the other. An operator comes before its right side
//! and that before its left side, as in Postgres. The words are in the order of
//! the items.

mod change;
mod need;
mod read;
mod rewrite;
mod tree;
mod wire;

pub use change::{both, compare, contains, either, follows, key, needed, negate, simplify};
pub use need::{Need, need};
pub use read::{Failed, Notice, read, read_plain, read_web, read_with};
pub use rewrite::rewrite;
pub use wire::{print, print_tree, receive, send};

use crate::vector::Weight;

/// The bytes of an item.
const ITEM: usize = 8;

/// An operator, with the numbers that Postgres gives them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Operator {
    /// `!`
    Not = 1,
    /// `&`
    And = 2,
    /// `|`
    Or = 3,
    /// `<->`, `<2>`...
    Phrase = 4,
}

impl Operator {
    /// How tightly it binds.
    fn binding(self) -> u8 {
        match self {
            Self::Or => 1,
            Self::And => 2,
            Self::Phrase => 3,
            Self::Not => 4,
        }
    }
}

/// A word of a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Word<'a> {
    /// The lexeme.
    pub lexeme: &'a [u8],
    /// The weights it may have, a bit each from that of D up; 0 for any.
    pub weights: u8,
    /// Whether it stands for each lexeme that starts with it.
    pub prefix: bool,
}

impl Word<'_> {
    /// Whether a place of this weight counts.
    pub fn takes(&self, weight: Weight) -> bool {
        self.weights == 0 || self.weights >> weight as u8 & 1 == 1
    }
}

/// An item of a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item<'a> {
    /// A word.
    Word(Word<'a>),
    /// An operator. The right side is the next item.
    Operator {
        /// Which.
        operator: Operator,
        /// How far apart the sides of a phrase are.
        distance: i16,
        /// How many items further the left side starts.
        left: usize,
    },
}

/// A value of `tsquery`.
///
/// Bytes that are none give a wrong answer or a panic, never anything worse.
#[derive(Clone, Copy, Debug)]
pub struct Query<'a> {
    items: &'a [[u8; ITEM]],
    text: &'a [u8],
}

impl<'a> Query<'a> {
    /// The value in these bytes.
    pub fn new(bytes: &'a [u8]) -> Self {
        let (count, rest) = bytes.split_first_chunk().unwrap_or((&[0; 4], &[]));
        let items = &rest.as_chunks().0[..u32::from_le_bytes(*count) as usize];
        Self {
            items,
            text: &rest[ITEM * items.len()..],
        }
    }

    /// The value in stored bytes, if they are one.
    pub fn checked(bytes: &'a [u8]) -> Option<Self> {
        let (count, rest) = bytes.split_first_chunk()?;
        let items = rest.as_chunks::<ITEM>().0;
        items.get(..u32::from_le_bytes(*count) as usize)?;
        let query = Self::new(bytes);
        // The stretches of items that are to be a side each.
        let mut sides = vec![];
        if !query.is_empty() {
            sides.push((0, query.len()));
        }
        while let Some((start, end)) = sides.pop() {
            let [kind, _, a, b, long @ ..] = query.items[start];
            let long = u32::from_le_bytes(long) as usize;
            let left = start.checked_add(long)?;
            match kind {
                0 => {
                    let len = usize::from(u16::from_le_bytes([a, b]));
                    let word = query.text.get(long..)?.get(..len)?;
                    if start + 1 != end || str::from_utf8(word).is_err() {
                        return None;
                    }
                }
                1 if start + 1 < end => sides.push((start + 1, end)),
                2..=4 if start + 1 < left && left < end => {
                    sides.push((start + 1, left));
                    sides.push((left, end));
                }
                _ => return None,
            }
        }
        Some(query)
    }

    /// How many words and operators it has.
    pub fn len(self) -> usize {
        self.items.len()
    }

    /// Whether it has none, and so finds nothing.
    pub fn is_empty(self) -> bool {
        self.items.is_empty()
    }

    /// The item of this number.
    #[inline]
    pub fn item(self, n: usize) -> Item<'a> {
        let [kind, flags, a, b, rest @ ..] = self.items[n];
        let (short, long) = (
            u16::from_le_bytes([a, b]),
            u32::from_le_bytes(rest) as usize,
        );
        let operator = match kind {
            0 => {
                return Item::Word(Word {
                    lexeme: &self.text[long..long + usize::from(short)],
                    weights: flags & 15,
                    prefix: flags & 16 != 0,
                });
            }
            1 => Operator::Not,
            2 => Operator::And,
            3 => Operator::Or,
            _ => Operator::Phrase,
        };
        Item::Operator {
            operator,
            distance: short as i16,
            left: long,
        }
    }

    /// Each item, from the first.
    pub fn iter(self) -> impl DoubleEndedIterator<Item = Item<'a>> {
        (0..self.len()).map(move |n| self.item(n))
    }

    /// Each word.
    pub fn words(self) -> impl Iterator<Item = Word<'a>> {
        self.iter().filter_map(|item| match item {
            Item::Word(word) => Some(word),
            Item::Operator { .. } => None,
        })
    }
}

/// An item with its word somewhere else.
#[derive(Clone, Copy, Debug)]
struct Node {
    /// `None` for a word.
    operator: Option<Operator>,
    distance: i16,
    flags: u8,
    at: usize,
    len: usize,
}

impl Node {
    fn operator(operator: Operator, distance: i16) -> Self {
        Self {
            operator: Some(operator),
            distance: if operator == Operator::Phrase {
                distance
            } else {
                0
            },
            flags: 0,
            at: 0,
            len: 0,
        }
    }
}

/// Appends the query whose items these are, each operator after its left and
/// then its right side, with the words in `text`.
fn assemble(nodes: &[Node], text: &[u8], out: &mut Vec<u8>) {
    let start = out.len();
    let words: usize = nodes.iter().map(|node| node.len).sum();
    out.reserve(4 + ITEM * nodes.len() + words);
    out.extend((nodes.len() as u32).to_le_bytes());
    out.resize(start + 4 + ITEM * nodes.len(), 0);
    // How many items each side that waits for its operator has.
    let mut sides: Vec<u32> = vec![];
    let put = |out: &mut Vec<u8>, n: usize, item: [u8; ITEM]| {
        let at = start + 4 + ITEM * (nodes.len() - 1 - n);
        out[at..at + ITEM].copy_from_slice(&item);
    };
    for (n, node) in nodes.iter().enumerate() {
        let Some(operator) = node.operator else {
            sides.push(1);
            continue;
        };
        let right = sides.pop().unwrap_or(0);
        let (left, size) = if operator == Operator::Not {
            (1, right + 1)
        } else {
            (right + 1, right + 1 + sides.pop().unwrap_or(0))
        };
        sides.push(size);
        let ([a, b], [c, d, e, f]) = (node.distance.to_le_bytes(), left.to_le_bytes());
        put(out, n, [operator as u8, 0, a, b, c, d, e, f]);
    }
    let mut at = 0u32;
    for (n, node) in nodes.iter().enumerate().rev() {
        if node.operator.is_none() {
            // Lexemes have at most 2,047 bytes.
            let ([a, b], [c, d, e, f]) = ((node.len as u16).to_le_bytes(), at.to_le_bytes());
            put(out, n, [0, node.flags, a, b, c, d, e, f]);
            out.extend_from_slice(&text[node.at..node.at + node.len]);
            at += node.len as u32;
        }
    }
}

/// The items of a query as [`assemble`] takes them; the words are in
/// `query.text`.
fn nodes(query: Query<'_>) -> impl Iterator<Item = Node> {
    query
        .items
        .iter()
        .enumerate()
        .rev()
        .map(move |(n, raw)| match query.item(n) {
            Item::Word(word) => Node {
                operator: None,
                distance: 0,
                flags: raw[1],
                at: u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize,
                len: word.lexeme.len(),
            },
            Item::Operator {
                operator, distance, ..
            } => Node::operator(operator, distance),
        })
}

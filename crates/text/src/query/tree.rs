//! Puts a query together from its words and operators.

use super::read::Notice;
use super::{Node, Operator, assemble};
use crate::dictionary::MAX_LEXEME;
use crate::refused::{LIMIT, Refused, refused};
use crate::vector::MAX_BYTES;

/// The largest that Postgres allocates.
const MAX_ALLOCATION: usize = 0x3fff_ffff;

/// A query being built. Stop words are left out at once.
#[derive(Default)]
pub(super) struct Tree {
    /// Each operator after its sides.
    nodes: Vec<Node>,
    text: Vec<u8>,
    /// What Postgres counts of the text: a zero byte more for each word.
    bytes: usize,
    /// The parts that have no operator yet.
    parts: Vec<Part>,
}

/// A part of a query. Where a phrase loses words, what is left is further
/// apart: by `before` from what is on its left, by `after` from what is on its
/// right. A part without a word has the same in both.
#[derive(Clone, Copy, Default)]
struct Part {
    empty: bool,
    before: i32,
    after: i32,
}

/// As in Postgres, what does not fit wraps.
fn add(a: i32, b: i32, c: i32) -> i32 {
    a.wrapping_add(b).wrapping_add(c)
}

impl Tree {
    pub fn word(&mut self, word: &str, flags: u8, text: &str) -> Result<(), Refused> {
        let too = |what| Err(refused(LIMIT, format!("{what} in tsquery: \"{text}\"")));
        if word.len() > MAX_LEXEME {
            return too("word is too long");
        }
        if self.bytes > MAX_BYTES {
            return too("value is too big");
        }
        self.nodes.push(Node {
            operator: None,
            distance: 0,
            flags,
            at: self.text.len(),
            len: word.len(),
        });
        self.text.extend_from_slice(word.as_bytes());
        self.bytes += word.len() + 1;
        self.parts.push(Part::default());
        Ok(())
    }

    pub fn stop(&mut self) {
        self.parts.push(Part {
            empty: true,
            ..Part::default()
        });
    }

    pub fn operator(&mut self, operator: Operator, distance: i16) {
        let right = self.parts.pop().unwrap_or_default();
        if operator == Operator::Not {
            if !right.empty {
                self.nodes.push(Node::operator(operator, 0));
            }
            self.parts.push(right);
            return;
        }
        let left = self.parts.pop().unwrap_or_default();
        let phrase = operator == Operator::Phrase;
        let apart = i32::from(distance);
        let part = match (left.empty, right.empty) {
            (true, true) => {
                let all = if phrase {
                    add(left.before, apart, right.before)
                } else {
                    left.before.max(right.before)
                };
                Part {
                    empty: true,
                    before: all,
                    after: all,
                }
            }
            (true, false) if phrase => Part {
                before: add(left.before, apart, right.before),
                ..right
            },
            (true, false) => right,
            (false, true) if phrase => Part {
                after: add(left.after, apart, right.after),
                ..left
            },
            (false, true) => left,
            (false, false) if phrase => {
                let apart = add(apart, left.after, right.before) as i16;
                self.nodes.push(Node::operator(operator, apart));
                Part {
                    empty: false,
                    before: left.before,
                    after: right.after,
                }
            }
            (false, false) => {
                self.nodes.push(Node::operator(operator, 0));
                Part::default()
            }
        };
        self.parts.push(part);
    }

    /// Appends the query.
    pub fn finish(self, out: &mut Vec<u8>) -> Result<Notice, Refused> {
        // An item takes twelve bytes there.
        if self.nodes.len() > (MAX_ALLOCATION - 8 - self.bytes) / 12 {
            return Err(refused(LIMIT, "tsquery is too large"));
        }
        assemble(&self.nodes, &self.text, out);
        Ok(Notice {
            empty: self.parts.is_empty(),
            only_stops: self.parts.last().is_some_and(|part| part.empty),
            long: false,
        })
    }
}

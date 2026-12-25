//! Queries made of queries, and what can be told of one.

use super::read::distance;
use super::{ITEM, Item, Node, Operator, Query, assemble, nodes};
use crate::refused::Refused;
use std::cmp::Ordering;

/// Appends one that finds what both find.
pub fn both(a: Query<'_>, b: Query<'_>, out: &mut Vec<u8>) {
    join(a, b, Node::operator(Operator::And, 0), out);
}

/// Appends one that finds what either finds.
pub fn either(a: Query<'_>, b: Query<'_>, out: &mut Vec<u8>) {
    join(a, b, Node::operator(Operator::Or, 0), out);
}

/// Appends one that finds `b` at this distance after `a`.
pub fn follows(a: Query<'_>, b: Query<'_>, apart: i32, out: &mut Vec<u8>) -> Result<(), Refused> {
    let apart = distance(i64::from(apart))?;
    join(a, b, Node::operator(Operator::Phrase, apart), out);
    Ok(())
}

/// One without items is as if it were not there.
fn join(a: Query<'_>, b: Query<'_>, by: Node, out: &mut Vec<u8>) {
    if a.is_empty() || b.is_empty() {
        let some = if a.is_empty() { b } else { a };
        assemble(&nodes(some).collect::<Vec<_>>(), some.text, out);
        return;
    }
    let moved = nodes(b).map(|node| Node {
        at: node.at + a.text.len(),
        ..node
    });
    let all: Vec<_> = nodes(a).chain(moved).chain([by]).collect();
    assemble(&all, &[a.text, b.text].concat(), out);
}

/// Appends one that finds what this one does not.
pub fn negate(query: Query<'_>, out: &mut Vec<u8>) {
    let mut all: Vec<_> = nodes(query).collect();
    if !query.is_empty() {
        all.push(Node::operator(Operator::Not, 0));
    }
    assemble(&all, query.text, out);
}

/// Appends the query without what follows a `!`, which an index cannot look
/// for: what it finds is among what this one finds. No items if that may be
/// anything.
pub fn simplify(query: Query<'_>, out: &mut Vec<u8>) {
    let mut kept: Vec<Node> = vec![];
    // Where each part starts that has no operator yet; `None` for anything.
    let mut parts: Vec<Option<usize>> = vec![];
    for node in nodes(query) {
        let Some(operator) = node.operator else {
            parts.push(Some(kept.len()));
            kept.push(node);
            continue;
        };
        let right = parts.pop().flatten();
        if operator == Operator::Not {
            if let Some(start) = right {
                kept.truncate(start);
            }
            parts.push(None);
            continue;
        }
        let left = parts.pop().flatten();
        parts.push(match (left, right) {
            (Some(start), Some(_)) => {
                kept.push(node);
                Some(start)
            }
            (some, other) if operator == Operator::Or => {
                if let Some(start) = some.or(other) {
                    kept.truncate(start);
                }
                None
            }
            (some, other) => some.or(other),
        });
    }
    assemble(&kept, query.text, out);
}

/// Whether a row must have one of the words for the query to find it.
pub fn needed(query: Query<'_>) -> bool {
    let mut parts = vec![];
    for item in query.iter().rev() {
        let part = match item {
            Item::Word(_) => true,
            Item::Operator { operator, .. } => {
                let right = parts.pop().unwrap_or(false);
                match operator {
                    Operator::Not => false,
                    Operator::Or => parts.pop().unwrap_or(false) && right,
                    _ => parts.pop().unwrap_or(false) || right,
                }
            }
        };
        parts.push(part);
    }
    parts.pop().unwrap_or(false)
}

/// Whether the first query has all the words of the second: `@>`.
pub fn contains(a: Query<'_>, b: Query<'_>) -> bool {
    let mut words: Vec<_> = a.words().map(|word| word.lexeme).collect();
    words.sort_unstable();
    b.words()
        .all(|word| words.binary_search(&word.lexeme).is_ok())
}

/// Postgres's order. Weights and stars do not count.
pub fn compare(a: Query<'_>, b: Query<'_>) -> Ordering {
    // Postgres ends each word with a zero byte.
    let bytes = |query: Query<'_>| query.text.len() + query.words().count();
    let sizes = a.len().cmp(&b.len());
    let order = sizes.then_with(|| bytes(a).cmp(&bytes(b)));
    if order.is_ne() {
        return order;
    }
    // The operators whose sides are not all compared, with how these compare
    // themselves and how many are left. Both queries are the same up to here.
    let mut open: Vec<(Ordering, u8)> = vec![];
    for (a, b) in a.iter().zip(b.iter()) {
        let order = match (a, b) {
            (Item::Operator { .. }, Item::Word(_)) => Ordering::Less,
            (Item::Word(_), Item::Operator { .. }) => Ordering::Greater,
            (Item::Word(a), Item::Word(b)) => crc(b.lexeme)
                .cmp(&crc(a.lexeme))
                .then_with(|| a.lexeme.cmp(b.lexeme)),
            (
                Item::Operator {
                    operator,
                    distance: near,
                    ..
                },
                Item::Operator {
                    operator: other,
                    distance: far,
                    ..
                },
            ) => {
                if operator == other {
                    let sides = if operator == Operator::Not { 1 } else { 2 };
                    open.push((far.cmp(&near), sides));
                    continue;
                }
                other.cmp(&operator)
            }
        };
        if order.is_ne() {
            return order;
        }
        while let Some((own, left)) = open.last_mut() {
            *left -= 1;
            if *left > 0 {
                break;
            }
            if own.is_ne() {
                return *own;
            }
            open.pop();
        }
    }
    Ordering::Equal
}

/// Appends bytes that are the same for queries that compare as equal, and for
/// no others.
pub fn key(query: Query<'_>, out: &mut Vec<u8>) {
    out.extend((query.len() as u32).to_le_bytes());
    for item in query.items {
        let mut item: [u8; ITEM] = *item;
        if item[0] == 0 {
            item[1] = 0;
        }
        out.extend(item);
    }
    out.extend_from_slice(query.text);
}

/// What Postgres orders words by: a CRC-32 whose table is meant for the other
/// order of bits.
pub(super) fn crc(word: &[u8]) -> i32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut n = 0;
        while n < 256 {
            let (mut value, mut bit) = (n as u32, 0);
            while bit < 8 {
                value = if value & 1 == 1 {
                    value >> 1 ^ 0xedb8_8320
                } else {
                    value >> 1
                };
                bit += 1;
            }
            table[n] = value;
            n += 1;
        }
        table
    };
    let crc = word.iter().fold(u32::MAX, |crc, byte| {
        TABLE[usize::from((crc >> 24) as u8 ^ byte)] ^ crc << 8
    });
    !crc as i32
}

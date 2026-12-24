//! The text form of a query, and the binary one that clients see.

use super::{Item, Node, Operator, Query, assemble, simplify};
use crate::dictionary::MAX_LEXEME;
use crate::message::Message;
use crate::refused::{INTERNAL, Refused, refused};
use crate::vector::{LAST_PLACE, MAX_BYTES, quote};
use std::io::Write;

/// What is still to be written.
enum Next {
    /// The part from this item on.
    Part {
        at: usize,
        /// How tightly what is around it binds.
        around: u8,
        /// Whether it is the right side of a phrase, which is no phrase itself
        /// without parentheses.
        right: bool,
    },
    Between(Operator, i16),
    Text(&'static str),
}

/// Appends the text form.
pub fn print(query: Query<'_>, out: &mut Vec<u8>) {
    if query.is_empty() {
        return;
    }
    let mut todo = vec![Next::Part {
        at: 0,
        around: 0,
        right: false,
    }];
    while let Some(next) = todo.pop() {
        let (at, around, right) = match next {
            Next::Part { at, around, right } => (at, around, right),
            Next::Text(text) => {
                out.extend_from_slice(text.as_bytes());
                continue;
            }
            Next::Between(operator, distance) => {
                let _ = match (operator, distance) {
                    (Operator::Or, _) => write!(out, " | "),
                    (Operator::Phrase, 1) => write!(out, " <-> "),
                    (Operator::Phrase, _) => write!(out, " <{distance}> "),
                    _ => write!(out, " & "),
                };
                continue;
            }
        };
        let (operator, distance, left) = match query.item(at) {
            Item::Word(word) => {
                quote(word.lexeme, out);
                flags(word.weights, word.prefix, out);
                continue;
            }
            Item::Operator {
                operator,
                distance,
                left,
            } => (operator, distance, left),
        };
        let binding = operator.binding();
        if operator == Operator::Not {
            out.push(b'!');
            todo.push(Next::Part {
                at: at + 1,
                around: binding,
                right: false,
            });
            continue;
        }
        if binding < around || operator == Operator::Phrase && right {
            out.extend_from_slice(b"( ");
            todo.push(Next::Text(" )"));
        }
        todo.push(Next::Part {
            at: at + 1,
            around: binding,
            right: operator == Operator::Phrase,
        });
        todo.push(Next::Between(operator, distance));
        todo.push(Next::Part {
            at: at + left,
            around: binding,
            right: false,
        });
    }
}

fn flags(weights: u8, prefix: bool, out: &mut Vec<u8>) {
    if weights == 0 && !prefix {
        return;
    }
    out.push(b':');
    if prefix {
        out.push(b'*');
    }
    for (bit, letter) in [(8, b'A'), (4, b'B'), (2, b'C'), (1, b'D')] {
        if weights & bit != 0 {
            out.push(letter);
        }
    }
}

/// Appends the text form of what an index can look for: `querytree`.
pub fn print_tree(query: Query<'_>, out: &mut Vec<u8>) {
    if query.is_empty() {
        return;
    }
    let mut simple = vec![];
    simplify(query, &mut simple);
    match Query::new(&simple) {
        none if none.is_empty() => out.push(b'T'),
        some => print(some, out),
    }
}

/// Appends the binary form.
pub fn send(query: Query<'_>, out: &mut Vec<u8>) {
    out.extend((query.len() as u32).to_be_bytes());
    for item in query.iter() {
        match item {
            Item::Word(word) => {
                out.extend([1, word.weights, u8::from(word.prefix)]);
                out.extend_from_slice(word.lexeme);
                out.push(0);
            }
            Item::Operator {
                operator, distance, ..
            } => {
                out.extend([2, operator as u8]);
                if operator == Operator::Phrase {
                    out.extend(distance.to_be_bytes());
                }
            }
        }
    }
}

/// Reads the binary form, and appends the value to `out`.
pub fn receive(message: &mut Message<'_>, out: &mut Vec<u8>) -> Result<(), Refused> {
    let bad = |what: &str| Err(refused(INTERNAL, what));
    let count = message.u32()? as usize;
    if count > 0x3fff_ffff / 12 {
        return bad("invalid size of tsquery");
    }
    let (mut nodes, mut text, mut bytes) = (vec![], vec![], 0);
    for n in 0..count {
        match message.u8()? {
            1 => {
                let (weights, prefix) = (message.u8()?, message.u8()?);
                let word = message.string()?;
                if weights > 15 {
                    return bad("invalid tsquery: invalid weight bitmap");
                }
                if word.is_empty() {
                    return bad("invalid tsquery: empty operand");
                }
                if word.len() > MAX_LEXEME {
                    return bad("invalid tsquery: operand too long");
                }
                if bytes > MAX_BYTES {
                    return bad("invalid tsquery: total operand length exceeded");
                }
                bytes += word.len() + 1;
                nodes.push(Node {
                    operator: None,
                    distance: 0,
                    flags: weights | u8::from(prefix != 0) << 4,
                    at: text.len(),
                    len: word.len(),
                });
                text.extend_from_slice(word.as_bytes());
            }
            2 => {
                let operator = match message.u8()? as i8 {
                    1 => Operator::Not,
                    2 => Operator::And,
                    3 => Operator::Or,
                    4 => Operator::Phrase,
                    other => {
                        let what = "invalid tsquery: unrecognized operator type";
                        return bad(&format!("{what} {other}"));
                    }
                };
                if n == count - 1 {
                    return bad("invalid pointer to right operand");
                }
                let mut distance = 0;
                if operator == Operator::Phrase {
                    distance = message.u16()?;
                    if distance > LAST_PLACE + 1 {
                        let what = "invalid tsquery: invalid phrase distance";
                        return bad(&format!("{what} {distance}"));
                    }
                }
                nodes.push(Node::operator(operator, distance as i16));
            }
            other => {
                return bad(&format!("unrecognized tsquery node type: {}", other as i8));
            }
        }
    }
    // How many parts are to come.
    let mut parts = 1usize;
    for (n, node) in nodes.iter().enumerate() {
        parts = match node.operator {
            None => parts - 1,
            Some(Operator::Not) => parts,
            Some(_) => parts + 1,
        };
        if parts == 0 && n + 1 < nodes.len() {
            return bad("malformed tsquery: extra nodes");
        }
    }
    if parts > 0 && count > 0 {
        return bad("malformed tsquery: operand not found");
    }
    nodes.reverse();
    assemble(&nodes, &text, out);
    Ok(())
}

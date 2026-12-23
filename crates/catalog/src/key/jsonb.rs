//! `jsonb` in keys, in the order of `jsonb_cmp`: a value's type; of a container how many
//! elements or pairs it has, and those in turn. A lone scalar is an array of one that sorts below
//! the others of one.

use pscale_exec::types::Datum;
use pscale_exec::types::jsonb::{Builder, Decimal, Item, JsonbRef, Shape, Tag, Token, Walk};
use pscale_exec::{ExecError, Result, SqlState};

use super::numeric::{NEGATIVE, POSITIVE, ZERO};
use super::{MAX, corrupt, split, split_at_byte};

/// The types, in Postgres's order.
const NULL: u8 = 1;
const STRING: u8 = 2;
const NUMBER: u8 = 3;
const FALSE: u8 = 4;
const TRUE: u8 = 5;
const ARRAY: u8 = 6;
const OBJECT: u8 = 7;

/// Appends a document behind its marker, or what makes the key longer than any stored one.
pub(super) fn append(out: &mut Vec<u8>, b: &[u8]) -> Result<()> {
    for token in Walk::new(JsonbRef::new(b).ok_or_else(corrupt)?) {
        if out.len() > MAX {
            return Ok(());
        }
        match token {
            Token::Begin(shape, len) => {
                out.push(if shape == Shape::Object {
                    OBJECT
                } else {
                    ARRAY
                });
                out.extend_from_slice(&(len as u32).to_be_bytes());
                if shape != Shape::Object {
                    out.push(u8::from(shape == Shape::Array));
                }
            }
            Token::Key(k) => push_string(out, k)?,
            Token::Scalar(item) => push_scalar(out, item)?,
            Token::End(_) => {}
        }
    }
    Ok(())
}

fn push_scalar(out: &mut Vec<u8>, item: Item<'_>) -> Result<()> {
    if let Some(n) = item.decimal() {
        out.push(NUMBER);
        push_number(out, &n);
        return Ok(());
    }
    out.push(match item.tag {
        Tag::Null => NULL,
        Tag::False => FALSE,
        Tag::True => TRUE,
        _ => STRING,
    });
    match item.tag {
        Tag::String => push_string(out, item.bytes),
        _ => Ok(()),
    }
}

/// A string up to a zero byte, which none has inside.
fn push_string(out: &mut Vec<u8>, s: &[u8]) -> Result<()> {
    if s.contains(&0) {
        let message = "a string with a zero byte";
        return Err(ExecError::new(SqlState::DataCorrupted, message));
    }
    out.extend_from_slice(&s[..s.len().min(MAX)]);
    out.push(0);
    Ok(())
}

/// As `push_numeric` writes one, but with an exponent of four bytes.
fn push_number(out: &mut Vec<u8>, n: &Decimal<'_>) {
    let from = out.len();
    if n.sign == 0 {
        out.push(ZERO);
        return;
    }
    out.push(POSITIVE);
    out.extend_from_slice(&(n.point ^ i32::MIN).to_be_bytes());
    for pair in n.digits[..n.digits.len().min(2 * MAX)].chunks(2) {
        let units = pair.get(1).map_or(0, |c| c - b'0');
        out.push(10 * (pair[0] - b'0') + units + 1);
    }
    out.push(0);
    if n.sign < 0 {
        out[from] = NEGATIVE;
        out[from + 1..].iter_mut().for_each(|b| *b = !*b);
    }
}

/// Takes a document off the front of `bytes`, behind its marker.
pub(super) fn take(mut bytes: &[u8]) -> Result<(Datum, &[u8])> {
    let mut made = Builder::new(None);
    // How many values each container around still takes, and whether it is an object.
    let mut around: Vec<(u32, bool)> = Vec::new();
    // Whether the document is one scalar, which stands in no container.
    let mut alone = false;
    loop {
        let ([kind], rest) = split(bytes)?;
        bytes = rest;
        match kind {
            NULL => made.copy(Item::NULL)?,
            FALSE | TRUE => made.copy(Item::bool(kind == TRUE))?,
            STRING => bytes = take_string(bytes, &mut made)?,
            NUMBER => {
                let (text, rest) = take_number(bytes)?;
                // One that is out of range was not written here.
                made.number(text.as_bytes()).map_err(|_| corrupt())?;
                bytes = rest;
            }
            ARRAY | OBJECT => {
                let (len, rest) = split(bytes)?;
                bytes = rest;
                let object = kind == OBJECT;
                let mut shape = Shape::Object;
                if !object {
                    let ([array], rest) = split(bytes)?;
                    bytes = rest;
                    shape = if array == 1 {
                        Shape::Array
                    } else {
                        Shape::Scalar
                    };
                }
                if shape == Shape::Scalar {
                    if alone || !around.is_empty() {
                        return Err(corrupt());
                    }
                    alone = true;
                    continue;
                }
                made.begin(shape)?;
                around.push((u32::from_be_bytes(len), object));
            }
            _ => return Err(corrupt()),
        }
        // Another key or value, if a container still takes one.
        while let Some((left, object)) = around.last_mut() {
            if *left > 0 {
                *left -= 1;
                if *object {
                    bytes = take_string(bytes, &mut made)?;
                }
                break;
            }
            made.end();
            around.pop();
        }
        if around.is_empty() {
            return Ok((made.build()?, bytes));
        }
    }
}

fn take_string<'a>(bytes: &'a [u8], made: &mut Builder<'_, '_>) -> Result<&'a [u8]> {
    let (s, rest) = split_at_byte(bytes, 0)?;
    std::str::from_utf8(s).map_err(|_| corrupt())?;
    made.copy(Item::string(s))?;
    Ok(rest)
}

/// Takes a number, as JSON writes it.
fn take_number(bytes: &[u8]) -> Result<(String, &[u8])> {
    let ([class], rest) = split(bytes)?;
    let flip = match class {
        ZERO => return Ok(("0".into(), rest)),
        POSITIVE => 0,
        NEGATIVE => 0xFF,
        _ => return Err(corrupt()),
    };
    let (point, rest) = split::<4>(rest)?;
    let point = i32::from_be_bytes(point.map(|b| b ^ flip)) ^ i32::MIN;
    let (pairs, rest) = split_at_byte(rest, flip)?;
    if pairs.is_empty() {
        return Err(corrupt());
    }
    let mut text = String::from(if flip == 0 { "0." } else { "-0." });
    for p in pairs {
        let pair = (p ^ flip) - 1;
        if pair > 99 {
            return Err(corrupt());
        }
        text.push(char::from(b'0' + pair / 10));
        text.push(char::from(b'0' + pair % 10));
    }
    text.truncate(text.trim_end_matches('0').len());
    text.push_str(&format!("e{point}"));
    Ok((text, rest))
}

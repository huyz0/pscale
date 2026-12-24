//! `parse_ident`: a qualified name as its parts.

use super::call::{Arg, Cx, Sink};
use crate::error::{ExecError, Result, SqlState};
use crate::types::array::Dim;

fn is_space(b: &u8) -> bool {
    matches!(b, b' ' | b'\t'..=b'\r')
}

fn starts(b: u8) -> bool {
    b == b'_' || b.is_ascii_alphabetic() || !b.is_ascii()
}

fn continues(b: &u8) -> bool {
    starts(*b) || b.is_ascii_digit() || *b == b'$'
}

fn trim(b: &[u8]) -> &[u8] {
    &b[b.iter().take_while(|b| is_space(b)).count()..]
}

/// Parts in quotes as they are and others in lower case. What follows the
/// last is refused if the second argument says so.
pub(super) fn parse(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let [Some(name), Some(strict)] = args else {
        return Ok(false);
    };
    let bad = |detail: &str| {
        let name = String::from_utf8_lossy(name);
        let message = format!("string is not a valid identifier: \"{name}\"");
        let e = ExecError::new(SqlState::InvalidParameterValue, message);
        match detail {
            "" => e,
            detail => e.with_detail(detail),
        }
    };
    // Parts are no longer than the text; what is left of it is copied first.
    let (writer, data) = out.array(name.len())?;
    each_part(name, *strict != [0], bad, |part| {
        writer.push(Some(part), data)
    })?;
    let len = writer.len() as i32;
    out.finish(&[Dim { len, lower: 1 }])
}

/// Gives each part of the qualified name `name` to `take`. `bad` makes an error of what is wrong with
/// it; if it is not `strict`, what follows the last part does not matter.
pub(crate) fn each_part<E>(
    name: &[u8],
    strict: bool,
    bad: impl Fn(&'static str) -> E,
    mut take: impl FnMut(&[u8]) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    let mut part = Vec::new(); // ALLOC: at most the text's length
    let mut rest = trim(name);
    let mut dot = false;
    loop {
        part.clear();
        match rest {
            [b'"', more @ ..] => {
                rest = more;
                loop {
                    let end = memchr::memchr(b'"', rest)
                        .ok_or_else(|| bad("String has unclosed double quotes."))?;
                    part.extend_from_slice(&rest[..end]);
                    rest = &rest[end + 1..];
                    match rest {
                        [b'"', more @ ..] => (part.push(b'"'), rest = more),
                        _ => break,
                    };
                }
                if part.is_empty() {
                    return Err(bad("Quoted identifier must not be empty."));
                }
            }
            [first, ..] if starts(*first) => {
                let len = rest.iter().take_while(|b| continues(b)).count();
                part.extend(rest[..len].iter().map(u8::to_ascii_lowercase));
                rest = &rest[len..];
            }
            [b'.', ..] => return Err(bad("No valid identifier before \".\".")),
            _ if dot => return Err(bad("No valid identifier after \".\".")),
            _ => return Err(bad("")),
        }
        take(&part)?;
        rest = trim(rest);
        match rest {
            [b'.', more @ ..] => (dot, rest) = (true, trim(more)),
            [_, ..] if strict => return Err(bad("")),
            _ => return Ok(()),
        }
    }
}

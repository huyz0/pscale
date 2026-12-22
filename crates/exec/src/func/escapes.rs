//! Patterns of `LIKE .. ESCAPE` and `SIMILAR TO` rewritten as those that
//! `LIKE` and `~` take: `like_escape` of `like_match.c` and
//! `similar_escape_internal` of `regexp.c`.

use super::kernel::{Arg, Out, Text, one};
use super::string::{each_char, width};
use super::{Entry, Run, table};
use crate::error::{ExecError, Result, SqlState};
use crate::types::{Datum, TypeKind};

table! {
    1637 "like_escape" (p: Text, escape: Text) -> Text |out| = like(p, escape, out);
    1986 "similar_to_escape" (p: Text, escape: Text) -> Text |out| = similar(p, escape, out);
    1987 "similar_to_escape" (p: Text) -> Text |out| = similar(p, b"\\", out);
}

/// `similar_escape`, of `SIMILAR TO` in views of Postgres before 13:
/// without an escape it is a backslash.
pub(super) static NULLABLE: &[Entry] = &[Entry {
    oid: 1623,
    name: "similar_escape",
    args: &[TypeKind::Text, TypeKind::Text],
    ret: TypeKind::Text,
    stable: false,
    run: Run::Nulls(|args, env| {
        let escape = match &args[1] {
            Datum::Null => b"\\",
            e => Text::of(e),
        };
        match &args[0] {
            Datum::Null => Ok(Datum::Null),
            p => one(TypeKind::Text, env.budget, |out| {
                similar(Text::of(p), escape, out)
            }),
        }
    }),
}];

/// The escape character, if there is one.
fn escape_of(escape: &[u8]) -> Result<Option<&[u8]>> {
    if escape.is_empty() {
        return Ok(None);
    }
    if width(escape) < escape.len() {
        let e = ExecError::new(SqlState::InvalidEscapeSequence, "invalid escape string");
        return Err(e.with_hint("Escape string must be empty or one character."));
    }
    Ok(Some(escape))
}

/// `p`, whose escape is another, with a backslash as its escape.
fn like(p: &[u8], escape: &[u8], out: &mut Out<'_>) -> Result<()> {
    let escape = escape_of(escape)?;
    if escape == Some(b"\\") {
        return out.put(p);
    }
    out.reserve(p.len())?;
    let mut escaped = false;
    for c in each_char(p) {
        if Some(c) == escape && !escaped {
            out.byte(b'\\')?;
            escaped = true;
            continue;
        }
        if c == b"\\" && !escaped {
            out.byte(b'\\')?;
        }
        out.put(c)?;
        escaped = false;
    }
    Ok(())
}

/// Where a pattern is in a bracket expression.
#[derive(Clone, Copy, PartialEq)]
enum Class {
    /// After its `[`.
    Open,
    /// After the `^` that follows it.
    Negated,
    /// Where a `]` ends it.
    Inside,
}

/// The regular expression that matches what the SQL pattern `p` does: all
/// of a text. Two escaped double quotes part `p` in three, of which the
/// middle one is a group; the first then matches as little as it can.
fn similar(p: &[u8], escape: &[u8], out: &mut Out<'_>) -> Result<()> {
    let escape = escape_of(escape)?;
    let (mut escaped, mut parts, mut depth) = (false, 0, 0);
    let mut class = Class::Open;
    out.reserve(p.len() + 6)?;
    out.put(b"^(?:")?;
    for c in each_char(p) {
        if escaped {
            escaped = false;
            if c == b"\"" && depth == 0 {
                out.put(match parts {
                    0 => b"){1,1}?(",
                    1 => b"){1,1}(?:",
                    _ => {
                        return Err(ExecError::new(
                            SqlState::InvalidUseOfEscapeCharacter,
                            "SQL regular expression may not contain more than two \
                             escape-double-quote separators",
                        ));
                    }
                })?;
                parts += 1;
                continue;
            }
            out.byte(b'\\')?;
            out.put(c)?;
            // Postgres does not notice a wide character after a wide escape.
            if c.len() == 1 || escape.is_none_or(|e| e.len() == 1) {
                class = Class::Inside;
            }
        } else if Some(c) == escape {
            escaped = true;
        } else if depth > 0 {
            if c == b"\\" {
                out.byte(b'\\')?;
            }
            out.put(c)?;
            class = match c {
                b"]" if class == Class::Inside => {
                    depth -= 1;
                    class
                }
                b"[" => {
                    depth += 1;
                    Class::Inside
                }
                b"^" if class == Class::Open => Class::Negated,
                [_, _, ..] if escape.is_some_and(|e| e.len() > 1) => class,
                _ => Class::Inside,
            };
        } else {
            match c {
                b"[" => {
                    depth = 1;
                    class = Class::Open;
                    out.put(c)?;
                }
                b"%" => out.put(b".*")?,
                b"_" => out.put(b".")?,
                b"(" => out.put(b"(?:")?,
                b"\\" | b"." | b"^" | b"$" => {
                    out.byte(b'\\')?;
                    out.put(c)?;
                }
                _ => out.put(c)?,
            }
        }
    }
    out.put(b")$")
}

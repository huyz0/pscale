//! `LIKE` and `ILIKE`: a port of Postgres's `MatchText` (like_match.c).

use crate::error::{ExecError, Result, SqlState};

/// `LIKE` (`MatchText`): `%` any run, `_` one character, `\` escapes;
/// `ci` folds ASCII case as `ILIKE` does under the `C` collation.
pub fn like(s: &[u8], p: &[u8], ci: bool) -> Result<bool> {
    Ok(match_text(s, p, ci)? == Like::True)
}

/// The outcome of one match attempt, as Postgres's `MatchText` returns it:
/// `Abort` means no later start position can match either.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Like {
    True,
    False,
    Abort,
}

fn char_len(b: u8) -> usize {
    match b {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

fn escape_at_end() -> ExecError {
    ExecError::new(
        SqlState::InvalidEscapeSequence,
        "LIKE pattern must not end with escape character",
    )
}

/// A port of Postgres's `MatchText` (like_match.c): the escape error is
/// raised only when matching reaches the trailing backslash, so a pattern
/// that fails earlier answers false, as in Postgres. ILIKE folds ASCII case,
/// which is what Postgres's lower() does under the C locale.
fn match_text(t: &[u8], p: &[u8], ci: bool) -> Result<Like> {
    let fold = |b: u8| if ci { b.to_ascii_lowercase() } else { b };
    if p == b"%" {
        return Ok(Like::True);
    }
    let (mut t, mut p) = (t, p);
    while !t.is_empty() && !p.is_empty() {
        match p[0] {
            b'\\' => {
                p = &p[1..];
                let Some(&c) = p.first() else {
                    return Err(escape_at_end());
                };
                if fold(c) != fold(t[0]) {
                    return Ok(Like::False);
                }
            }
            b'%' => {
                p = &p[1..];
                while let Some(&c) = p.first() {
                    if c == b'%' {
                        p = &p[1..];
                    } else if c == b'_' {
                        if t.is_empty() {
                            return Ok(Like::Abort);
                        }
                        t = &t[char_len(t[0]).min(t.len())..];
                        p = &p[1..];
                    } else {
                        break;
                    }
                }
                if p.is_empty() {
                    return Ok(Like::True);
                }
                let first = if p[0] == b'\\' {
                    match p.get(1) {
                        Some(&c) => fold(c),
                        None => return Err(escape_at_end()),
                    }
                } else {
                    fold(p[0])
                };
                while !t.is_empty() {
                    if fold(t[0]) == first {
                        let m = match_text(t, p, ci)?;
                        if m != Like::False {
                            return Ok(m);
                        }
                    }
                    t = &t[char_len(t[0]).min(t.len())..];
                }
                return Ok(Like::Abort);
            }
            b'_' => {
                t = &t[char_len(t[0]).min(t.len())..];
                p = &p[1..];
                continue;
            }
            c => {
                if fold(c) != fold(t[0]) {
                    return Ok(Like::False);
                }
            }
        }
        t = &t[1..];
        p = &p[1..];
    }
    if !t.is_empty() {
        return Ok(Like::False);
    }
    while p.first() == Some(&b'%') {
        p = &p[1..];
    }
    Ok(if p.is_empty() {
        Like::True
    } else {
        Like::Abort
    })
}

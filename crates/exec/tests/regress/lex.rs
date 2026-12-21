//! Tokens of the regression statements: words (lower-cased), quoted
//! names, numbers, strings and operators; `--` comments are dropped.

use super::sql::Unsupported;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Word(String),
    Quoted(String),
    Num(String),
    Str(String),
    Op(String),
}

pub fn lex(s: &str) -> Result<Vec<Tok>, Unsupported> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'-' && b.get(i + 1) == Some(&b'-') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let st = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                i += 1;
            }
            out.push(Tok::Word(s[st..i].to_ascii_lowercase()));
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let st = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_') {
                // An exponent's sign.
                if (b[i] == b'e' || b[i] == b'E') && matches!(b.get(i + 1), Some(b'+' | b'-')) {
                    i += 1;
                }
                i += 1;
            }
            if s[st..i].starts_with("0x")
                || s[st..i].starts_with("0o")
                || s[st..i].starts_with("0b")
            {
                return Err("non-decimal integer literal".into());
            }
            out.push(Tok::Num(s[st..i].to_string()));
        } else if c == b'\'' || ((c == b'E' || c == b'e') && b.get(i + 1) == Some(&b'\'')) {
            if c != b'\'' {
                return Err("E'' string".into());
            }
            i += 1;
            let mut v = String::new();
            loop {
                let Some(&d) = b.get(i) else {
                    return Err("unterminated string".into());
                };
                if d == b'\'' {
                    if b.get(i + 1) == Some(&b'\'') {
                        v.push('\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                let ch = s[i..].chars().next().ok_or("bad utf-8")?;
                v.push(ch);
                i += ch.len_utf8();
            }
            out.push(Tok::Str(v));
        } else if c == b'"' {
            let st = i + 1;
            i = st;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            out.push(Tok::Quoted(s[st..i].to_string()));
            i += 1;
        } else {
            const OPS: [&str; 10] = [
                "::", "<=", ">=", "<>", "!=", "||", "!~~*", "!~~", "~~*", "~~",
            ];
            if let Some(op) = OPS.iter().find(|o| s[i..].starts_with(**o)) {
                out.push(Tok::Op((*op).into()));
                i += op.len();
            } else if b"(),;.*+-/%<>=".contains(&c) {
                out.push(Tok::Op((c as char).to_string()));
                i += 1;
            } else {
                return Err(format!("operator {}", c as char));
            }
        }
    }
    Ok(out)
}

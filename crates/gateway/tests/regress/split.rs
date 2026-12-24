//! A psql script as the statements psql sends (`psqlscan.l`): each ends at a `;` outside
//! quotes, comments and parentheses, and a line that begins with `\` is a command of psql's own.

/// The statements and psql commands of `text` in order, comments before one left out. The data of
/// a `COPY FROM STDIN` follows it, after `;` and a line's end.
pub fn split(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let (mut out, mut start, mut i, mut depth) = (Vec::new(), 0, 0, 0usize);
    // Nothing but spaces and comments since `start`.
    let mut empty = true;
    // `standard_conforming_strings`, which psql is told of.
    let mut conforming = true;
    while i < b.len() {
        let rest = &text[i..];
        if rest.starts_with("--") {
            i += rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with("/*") {
            i += comment(rest);
        } else if b[i] == b'\'' {
            let word = i > 0 && matches!(b[i - 1], b'e' | b'E');
            let own = word && (i == 1 || !b[i - 2].is_ascii_alphanumeric());
            let unicode = i > 0 && b[i - 1] == b'&';
            i += quoted(rest, b'\'', own || !(conforming || unicode));
        } else if b[i] == b'"' {
            i += quoted(rest, b'"', false);
        } else if b[i] == b'$'
            && let Some(len) = dollar(rest)
        {
            i += len;
        } else if b[i] == b'\\' && empty {
            let end = i + rest.find('\n').unwrap_or(rest.len());
            out.push(text[i..end].trim_end().to_string());
            (start, i) = (end, end);
            continue;
        } else if b[i] == b'\\' && rest[1..].starts_with(|c: char| c.is_ascii_lowercase()) {
            // `\gset` and its kin send what is there, and take the rest of the line.
            out.push(text[start..i].trim().to_string());
            let end = i + rest.find('\n').unwrap_or(rest.len());
            out.push(text[i..end].trim_end().to_string());
            (start, i, empty) = (end, end, true);
            continue;
        } else if b[i] == b';' && depth == 0 {
            if !empty {
                out.push(text[start..i].trim().to_string());
            }
            i += 1;
            let lower = text[start..i].to_ascii_lowercase();
            if lower.contains("standard_conforming_strings") && !lower.starts_with("show") {
                conforming = !lower.contains("off");
            }
            // Data follows it, unless the statement is one that fails before it is read: then the
            // next statement does.
            let end = text[i..]
                .find("\n\\.\n")
                .filter(|_| lower.contains("from stdin"));
            if let Some(end) = end
                && !text[i..i + end].lines().any(is_statement)
                && let Some(last) = out.last_mut()
            {
                last.push_str(";\n");
                last.push_str(&text[i..=i + end][1..]);
                i += end + 3;
            }
            (start, empty) = (i, true);
            continue;
        } else {
            match b[i] {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            // `\;` is sent as `;`, one message.
            i += if rest.starts_with("\\;") { 2 } else { 1 };
            if !b[i - 1].is_ascii_whitespace() && empty {
                (start, empty) = (i - 1, false);
            }
            continue;
        }
        if empty && !matches!(b[i - 1], b'\n' | b'/') && !rest.starts_with("--") {
            (start, empty) = (text.len() - rest.len(), false);
        }
    }
    if !empty {
        out.push(text[start..].trim().to_string());
    }
    out.iter().map(|s| s.replace("\\;", ";")).collect()
}

/// Whether a line where data may be is a statement.
fn is_statement(line: &str) -> bool {
    line.starts_with(|c: char| c.is_ascii_alphabetic()) && line.ends_with(';')
}

/// The length of a comment, comments in it included.
fn comment(s: &str) -> usize {
    let (mut i, mut depth) = (2, 1);
    while depth > 0 && i < s.len() {
        let rest = &s.as_bytes()[i..];
        let step = if rest.starts_with(b"/*") {
            depth += 1;
            2
        } else if rest.starts_with(b"*/") {
            depth -= 1;
            2
        } else {
            1
        };
        i += step;
    }
    i
}

fn quoted(s: &str, end: u8, escapes: bool) -> usize {
    let b = s.as_bytes();
    let mut i = 1;
    while i < b.len() && b[i] != end {
        i += if escapes && b[i] == b'\\' { 2 } else { 1 };
    }
    i + 1
}

/// The length of a dollar-quoted string, if one begins here.
fn dollar(s: &str) -> Option<usize> {
    let tag = &s[..s[1..].find('$')? + 2];
    let name = &tag[1..tag.len() - 1];
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some(tag.len() * 2 + s[tag.len()..].find(tag)?)
}

#[test]
fn a_script_splits_as_psql_splits_it() {
    let got = split(
        "-- one\nselect 1; /* a /* b; */ c; */ select ';', \"a;\", E'\\';' ;\n\\d t\nselect (2;3); \
         select $a$ ; $$ $a$, $1\\; select 4 \\gset x\ncopy t from stdin;\n1;2\n\\.\nselect 5",
    );
    let want = [
        "select 1",
        "select ';', \"a;\", E'\\';'",
        "\\d t",
        "select (2;3)",
        "select $a$ ; $$ $a$, $1; select 4",
        "\\gset x",
        "copy t from stdin;\n1;2\n",
        "select 5",
    ];
    assert_eq!(got, want);
}

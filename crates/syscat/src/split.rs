//! Names as text (`varlena.c`, `regproc.c`).

/// `NAMEDATALEN` less the terminator.
const MAX: usize = 63;

/// `scanner_isspace`.
pub(crate) fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t'..='\r')
}

/// `stringToQualifiedNameList`: the names that dots join in `s`, those outside quotes in lower
/// case. `None` if it is no such list.
pub(crate) fn qualified(s: &str) -> Option<Vec<String>> {
    let mut names = Vec::new();
    let mut rest = s.trim_start_matches(is_space);
    loop {
        let mut name = String::new();
        if let Some(mut quoted) = rest.strip_prefix('"') {
            loop {
                let (part, after) = quoted.split_once('"')?;
                name.push_str(part);
                let Some(more) = after.strip_prefix('"') else {
                    rest = after;
                    break;
                };
                name.push('"');
                quoted = more;
            }
        } else {
            let end = rest.find(|c| c == '.' || is_space(c));
            let (word, after) = rest.split_at(end.unwrap_or(rest.len()));
            if word.is_empty() {
                return None;
            }
            name = word.to_ascii_lowercase();
            rest = after;
        }
        name.truncate(name.floor_char_boundary(MAX));
        names.push(name);
        rest = rest.trim_start_matches(is_space);
        if rest.is_empty() {
            return Some(names);
        }
        rest = rest.strip_prefix('.')?.trim_start_matches(is_space);
    }
}

/// The name before the first parenthesis in `s`, and what stands behind it.
pub(crate) fn before_arguments(s: &str) -> Option<(&str, &str)> {
    let (open, _) = outside_quotes(s).find(|&(_, c)| c == '(')?;
    Some((&s[..open], &s[open + 1..]))
}

/// The text of each type in `rest`, a function's arguments behind their parenthesis
/// (`parseNameAndArgTypes`); or what is wrong with it.
pub(crate) fn arguments(rest: &str) -> Result<Vec<&str>, &'static str> {
    let rest = rest.trim_end_matches(is_space);
    let rest = rest
        .strip_suffix(')')
        .ok_or("expected a right parenthesis")?;
    let mut types = Vec::new();
    let mut rest = rest.trim_start_matches(is_space);
    while !rest.is_empty() {
        let mut depth = 0;
        let comma = outside_quotes(rest).find(|&(_, c)| {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                _ => {}
            }
            c == ',' && depth == 0
        });
        if depth != 0 || comma.is_none() && rest.matches('"').count() % 2 == 1 {
            return Err("improper type name");
        }
        let Some((comma, _)) = comma else {
            types.push(rest.trim_end_matches(is_space));
            break;
        };
        types.push(rest[..comma].trim_end_matches(is_space));
        rest = rest[comma + 1..].trim_start_matches(is_space);
        if rest.is_empty() {
            return Err("expected a type name");
        }
    }
    Ok(types)
}

/// The characters of `s` that are not in double quotes, and where they are.
fn outside_quotes(s: &str) -> impl Iterator<Item = (usize, char)> {
    let mut quoted = false;
    s.char_indices().filter(move |&(_, c)| {
        quoted ^= c == '"';
        !quoted && c != '"'
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualified_names_split_at_their_dots() {
        let split = |s| qualified(s).map(|n| n.join("|"));
        for (s, names) in [
            ("a", "a"),
            (" A . \"B\"\"c. d\" ", "a|B\"c. d"),
            ("\"\"", ""),
            ("a\"b", "a\"b"),
            ("É", "É"),
        ] {
            assert_eq!(split(s).as_deref(), Some(names), "{s}");
        }
        for s in ["", " ", "a.", ".a", "a b", "\"a", "a..b", "\"a\"b"] {
            assert_eq!(split(s), None, "{s}");
        }
        let long = "é".repeat(40);
        assert_eq!(split(&long), Some("é".repeat(31)));
    }

    #[test]
    fn arguments_split_at_the_commas_between_types() {
        let split = |s| {
            let (name, rest) = before_arguments(s).ok_or("no parenthesis")?;
            arguments(rest).map(|t| format!("{name}|{}", t.join("|")))
        };
        for (s, parts) in [
            ("f()", "f|"),
            ("f( ) ", "f|"),
            (
                "a.\"(\"(int , numeric(1,2)[])",
                "a.\"(\"|int|numeric(1,2)[]",
            ),
            ("f(\"a,b\",c)", "f|\"a,b\"|c"),
        ] {
            assert_eq!(split(s).as_deref(), Ok(parts), "{s}");
        }
        for (s, e) in [
            ("f", "no parenthesis"),
            ("\"f(\"", "no parenthesis"),
            ("f(", "expected a right parenthesis"),
            ("f(int", "expected a right parenthesis"),
            ("f(int,)", "expected a type name"),
            ("f(int()", "improper type name"),
            ("f(\"int)", "improper type name"),
        ] {
            assert_eq!(split(s).as_deref(), Err(&e), "{s}");
        }
    }
}

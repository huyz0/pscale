//! A qualified name as text (`varlena.c`).

/// `NAMEDATALEN` less the terminator.
const MAX: usize = 63;

/// `scanner_isspace`.
pub fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t'..='\r')
}

/// `stringToQualifiedNameList`: the names that dots join in `s`, those outside quotes in lower
/// case. `None` if it is no such list.
pub fn qualified(s: &str) -> Option<Vec<String>> {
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
}

//! `EXECUTE` of plain literals read without the parser, whose tree costs more than all the rest of a
//! short statement that is prepared.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{AConst, Boolean, Float, Integer, Node, String as Text, a_const::Val};
use pscale_exec::func::quote_ident;

use super::cursor::{Execute, Given, piece};

/// What the parser makes of `sql`, if it is one `EXECUTE` of a plain name with numbers, strings, `NULL`,
/// `TRUE` and `FALSE` only; `None` leaves it to the parser, for its errors too. `strings` is
/// `standard_conforming_strings`.
pub fn plain_execute(sql: &str, strings: bool) -> Option<Execute> {
    let (word, rest) = sql.split_at_checked(7)?;
    if !word.eq_ignore_ascii_case("execute") || !rest.starts_with([' ', '\n', '\t']) {
        return None;
    }
    let rest = rest.trim_ascii_start();
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let end = rest.find(|c| !is_name(c)).unwrap_or(rest.len());
    let name = rest[..end].to_ascii_lowercase();
    // A longer one is cut.
    if name.len() > 63 || quote_ident(&name) != name {
        return None;
    }
    let mut rest = rest[end..].trim_ascii_start();
    let mut values = None;
    if let Some(within) = rest.strip_prefix('(') {
        let from = sql.len() - within.len();
        let mut parsed = Vec::new();
        rest = within;
        loop {
            rest = rest.trim_ascii_start();
            let (value, end) = literal(rest, strings)?;
            parsed.push(constant(value, sql.len() - rest.len()));
            rest = rest[end..].trim_ascii_start();
            let more = rest.starts_with(',');
            if !more && !rest.starts_with(')') {
                return None;
            }
            rest = &rest[1..];
            if !more {
                break;
            }
        }
        let text = piece(sql, 0, from, sql.len() - rest.len() - 1);
        values = Some(Given { parsed, text });
    }
    let rest = rest.trim_ascii();
    let over = rest.is_empty() || rest == ";";
    over.then_some(Execute { name, values })
}

fn constant(val: Option<Val>, at: usize) -> Node {
    let constant = AConst {
        isnull: val.is_none(),
        location: at as i32,
        val,
    };
    Node {
        node: Some(N::AConst(constant)),
    }
}

/// The literal that `s` begins with, and its length.
fn literal(s: &str, strings: bool) -> Option<(Option<Val>, usize)> {
    if let Some(within) = s.strip_prefix('\'') {
        let end = within.find(['\'', '\\'].as_slice())?;
        // A backslash is an ordinary character only in standard strings.
        let end = match within.as_bytes()[end] {
            b'\\' if strings => within.find('\'')?,
            b'\\' => return None,
            _ => end,
        };
        // Two quotes are one within the string.
        if within[end + 1..].starts_with('\'') {
            return None;
        }
        let sval = within[..end].to_string();
        return Some((Some(Val::Sval(Text { sval })), end + 2));
    }
    let end = s.find([' ', '\n', '\t', ',', ')'].as_slice())?;
    let word = &s[..end];
    let is = |w: &str| word.eq_ignore_ascii_case(w);
    let val = match word {
        _ if is("null") => None,
        _ if is("true") || is("false") => Some(Val::Boolval(Boolean {
            boolval: is("true"),
        })),
        _ => Some(number(word)?),
    };
    Some((val, end))
}

/// `-12`, `12.5`: digits with one point within them at most.
fn number(word: &str) -> Option<Val> {
    let digits = word.strip_prefix('-').unwrap_or(word);
    let whole = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let fits = match digits.split_once('.') {
        Some((a, b)) if whole(a) && whole(b) => None,
        None if whole(digits) => digits.parse::<i32>().ok(),
        _ => return None,
    };
    Some(match fits {
        Some(n) if digits.len() < word.len() => Val::Ival(Integer { ival: -n }),
        Some(ival) => Val::Ival(Integer { ival }),
        None => Val::Fval(Float { fval: word.into() }),
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::parse::parse;
    use crate::utility::{Utility, utility};

    fn parsed(sql: &str, strings: bool) -> Option<Execute> {
        let all = parse(sql, strings).ok()?;
        let [one] = &all[..] else { return None };
        match utility(one, sql) {
            Ok(Some(Utility::Execute(e))) => Some(*e),
            _ => None,
        }
    }

    #[test]
    fn plain_statements_need_no_parser() {
        for sql in [
            "execute a",
            "EXECUTE A_1 ;",
            "execute one(1)",
            "execute one (0, -5, 12.50, -0.5, 007, 2147483647, -2147483648, 99999999999999999999 )",
            "execute\tone ( 'x' ,'é \\ y',\n'' , NULL, true, False);  ",
        ] {
            let quick = plain_execute(sql, true);
            assert!(quick.is_some(), "{sql}");
            assert_eq!(quick, parsed(sql, true), "{sql}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(20_000))]

        /// Whatever is read here, the parser reads alike; it may refuse nothing that is taken.
        #[test]
        fn what_is_read_is_what_the_parser_reads(
            words in prop::collection::vec(prop::sample::select(vec![
                "execute", "one", "select", "int", "\"a\"", "(", ")", ",", ";", " ", "\n", "'", "''", "'a'",
                "'\\'", "\\", "-", "5", "05", "1.5", ".5", "5.", "1e3", "0x1F", "1_0", "2147483648", "null",
                "true", "e'a'", "$1", "é", "--", "/*", "*/", "+", "a", "x'1'", "\u{b}", "\r", "::int",
            ]), 0..9),
            whole in any::<bool>(),
            strings in any::<bool>(),
        ) {
            let words = words.concat();
            let sql = if whole { format!("execute one ({words})") } else { format!("execute {words}") };
            if let Some(quick) = plain_execute(&sql, strings) {
                prop_assert_eq!(Some(quick), parsed(&sql, strings), "{}", sql);
            }
        }
    }
}

//! A bound on operator chains, read from the tokens before the grammar sees them.
//!
//! Postgres's grammar parses `1 + 1 + ...` at any length into a tree as deep as the chain, and
//! only its analyser's stack check stops it (`54001` past 8,164 terms on a default
//! `max_stack_depth`). libpg_query serialises that tree recursively, and in time quadratic in
//! its depth, before any Rust code can measure it: a million-term chain overflows the stack in
//! C. So the text is first split by Postgres's own scanner (`ffi::scan`, with the statement's
//! `standard_conforming_strings`), and a statement whose operators could nest deeper than
//! [`MAX_CHAIN`] is refused with `54001` unparsed. Using the real scanner, not a copy of its
//! rules, is what keeps a literal or comment from hiding a chain.
//!
//! The estimate counts every operator token and operator keyword between the separators that
//! end a chain (`,`, `;`, `AND`, `OR`, and `WHEN`, `THEN`, `ELSE` inside a `CASE`), summed over
//! the brackets and `CASE` levels enclosing it. A keyword after `.` is a name
//! (`attr_name: ColLabel`), never a separator. The count over-counts (a sibling `x = 1` adds as
//! much as a nested one) and never under-counts a chain, so it can only refuse a statement with
//! more than [`MAX_CHAIN`] operators in one bracket level, which Postgres refuses long before.

use pg_query::protobuf::Token as T;

use crate::ffi;

/// The most operators one nesting path may hold before the statement is refused unparsed:
/// over twice the chain Postgres's analyser accepts, so it never decides an answer Postgres
/// gives, and well inside what libpg_query serialises on [`crate::STACK_BYTES`].
pub const MAX_CHAIN: usize = 20_000;

/// What a token does to the count.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Operator,
    Separator,
    Open(u8),
    Close(u8),
    Dot,
    Comment,
    Other,
}

/// The role of scanner token `t` (`gram.y`'s `a_expr` operators and Postgres's token codes).
fn role(t: i32) -> Role {
    const OPERATORS: [T; 26] = [
        T::Ascii37,
        T::Ascii42,
        T::Ascii43,
        T::Ascii45,
        T::Ascii47,
        T::Ascii60,
        T::Ascii61,
        T::Ascii62,
        T::Ascii94,
        T::Op,
        T::Typecast,
        T::LessEquals,
        T::GreaterEquals,
        T::NotEquals,
        T::Is,
        T::Not,
        T::Like,
        T::Ilike,
        T::Similar,
        T::Between,
        T::InP,
        T::Collate,
        T::At,
        T::Operator,
        T::Isnull,
        T::Notnull,
    ];
    const MORE_OPERATORS: [T; 2] = [T::Escape, T::Overlaps];
    const SEPARATORS: [T; 7] = [
        T::Ascii44,
        T::Ascii59,
        T::And,
        T::Or,
        T::When,
        T::Then,
        T::Else,
    ];
    let Ok(t) = T::try_from(t) else {
        return Role::Other;
    };
    match t {
        T::Ascii40 => Role::Open(b'('),
        T::Ascii41 => Role::Close(b'('),
        T::Ascii91 => Role::Open(b'['),
        T::Ascii93 => Role::Close(b'['),
        T::Case => Role::Open(b'c'),
        T::EndP => Role::Close(b'c'),
        T::Ascii46 => Role::Dot,
        T::SqlComment | T::CComment => Role::Comment,
        t if OPERATORS.contains(&t) || MORE_OPERATORS.contains(&t) => Role::Operator,
        t if SEPARATORS.contains(&t) => Role::Separator,
        _ => Role::Other,
    }
}

/// Running count of operators per open bracket, innermost last, and their sum.
struct Levels {
    open: Vec<(u8, usize)>,
    top: usize,
    total: usize,
}

impl Levels {
    fn op(&mut self) -> bool {
        self.top += 1;
        self.total += 1;
        self.total > MAX_CHAIN
    }
    fn separate(&mut self) {
        self.total -= self.top;
        self.top = 0;
    }
    fn push(&mut self, kind: u8) {
        self.open.push((kind, self.top));
        self.top = 0;
    }
    fn pop(&mut self, kind: u8) {
        if self.open.last().is_some_and(|(k, _)| *k == kind) {
            self.separate();
            self.top = self.open.pop().map_or(0, |(_, t)| t);
        }
    }
}

/// Whether some nesting path of `sql` holds more than [`MAX_CHAIN`] operators. Text the
/// scanner rejects is left to the parser, which rejects it the same way before building a tree.
pub(crate) fn too_long(sql: &str, standard_conforming_strings: bool) -> bool {
    // Every operator takes at least two bytes with its operand; short text skips the scan.
    if sql.len() <= 2 * MAX_CHAIN {
        return false;
    }
    let Some(tokens) = ffi::scan(sql, standard_conforming_strings) else {
        return false;
    };
    let mut l = Levels {
        open: Vec::new(),
        top: 0,
        total: 0,
    };
    let mut after_dot = false;
    for t in tokens {
        let r = role(t.token);
        if r == Role::Comment {
            continue;
        }
        if std::mem::replace(&mut after_dot, r == Role::Dot) {
            // A name after `.`, whatever the word.
            continue;
        }
        match r {
            Role::Operator if l.op() => return true,
            Role::Separator => l.separate(),
            Role::Open(k) => l.push(k),
            Role::Close(k) => l.pop(k),
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(n: usize, op: &str) -> String {
        format!("select {}", vec!["1"; n].join(op))
    }

    #[test]
    fn long_chains_are_refused_and_separated_ones_are_not() {
        assert!(!too_long(&chain(MAX_CHAIN, " + "), true));
        // Exactly the bound in operators passes; one more is refused.
        assert!(!too_long(&chain(MAX_CHAIN + 1, " + "), true));
        assert!(too_long(&chain(MAX_CHAIN + 2, " + "), true));
        assert!(too_long(&chain(MAX_CHAIN + 2, "+"), true));
        assert!(too_long(&chain(MAX_CHAIN + 2, " is not "), true));
        assert!(too_long(&chain(MAX_CHAIN + 2, "::int::"), true));
        for sep in [", ", " and ", " OR ", "; select "] {
            assert!(
                !too_long(&chain(3 * MAX_CHAIN, &format!(" + 1{sep}")), true),
                "{sep}"
            );
        }
        let when = format!(
            "select case {} end",
            "when x = 1 then 2 ".repeat(3 * MAX_CHAIN)
        );
        assert!(!too_long(&when, true));
    }

    #[test]
    fn a_separator_ends_only_its_own_bracket_level() {
        let half = MAX_CHAIN / 2 + 1;
        let inner = vec!["1"; half].join("+");
        // The comma inside the call ends the argument's chain, not the one around the call.
        assert!(too_long(&format!("select {inner}+f({inner}, 1)"), true));
        // After the call closes, the chain around it continues without the argument's.
        assert!(!too_long(&format!("select f({inner}) + {inner}"), true));
        // Array brackets and CASE are levels the same way.
        assert!(too_long(&format!("select {inner}+array[{inner}, 1]"), true));
        assert!(!too_long(&format!("select array[{inner}] + {inner}"), true));
        assert!(!too_long(
            &format!("select case when true then {inner} end + {inner}"),
            true
        ));
    }

    #[test]
    fn brackets_and_case_add_their_levels() {
        let half = MAX_CHAIN / 2 + 1;
        let inner = vec!["1"; half].join("+");
        assert!(too_long(&format!("select {inner}+({inner})"), true));
        assert!(too_long(&format!("select {inner}+array[{inner}]"), true));
        assert!(too_long(
            &format!("select {inner}+case when true then {inner} end"),
            true
        ));
        // A closed bracket gives its operators back.
        assert!(!too_long(&format!("select ({inner}), ({inner})"), true));
        // An unmatched closer is ignored.
        assert!(too_long(&format!("select {inner} ] end ) + {inner}"), true));
    }

    #[test]
    fn literals_and_comments_hide_operators() {
        // Spaced: Postgres's scanner reads a run of `+` in time quadratic in its length.
        let ops = " +".repeat(3 * MAX_CHAIN);
        for text in [
            format!("select '{ops}'"),
            format!("select 'it''s{ops}'"),
            format!("select \"{ops}\""),
            format!("select $$ {ops} $$"),
            format!("select $a$ $$ {ops} $a$"),
            format!("select 1 -- {ops}"),
            format!("select /* /* */ {ops} */ 1"),
            format!("select E'\\'{ops}'"),
        ] {
            assert!(!too_long(&text, true), "{}", &text[..20]);
        }
        // Without standard_conforming_strings a backslash escapes the quote, so the operators
        // after `'\'` are inside the literal; with it they are outside.
        let escaped = format!("select '\\' {ops} 1 --'");
        assert!(!too_long(&escaped, false));
        assert!(too_long(&escaped, true));
        // A parameter is not a dollar quote; text the scanner rejects is left to the parser.
        assert!(too_long(&format!("select $1 {ops}"), true));
        assert!(!too_long(&format!("select '{ops}"), true));
        assert!(!too_long(&format!("select $q$ {ops}"), true));
        assert!(!too_long(&format!("select /* {ops}"), true));
        assert!(too_long(&format!("select a$b {ops}"), true));
    }

    #[test]
    fn nothing_postgres_reads_as_a_chain_is_hidden() {
        let n = MAX_CHAIN + 2;
        // A `--` comment ends at a carriage return too.
        assert!(too_long(
            &format!("select 1 --\r{}", " + 1".repeat(n)),
            true
        ));
        // Keywords after `.` are column labels, not separators, with or without spaces.
        assert!(too_long(
            &format!("select t.and{}", " + t.and".repeat(n)),
            true
        ));
        assert!(too_long(
            &format!("select t. /* c */ or{}", " + t . -- c\n or".repeat(n)),
            true
        ));
        assert!(too_long(
            &format!("select t.case{}", " + t.end".repeat(n)),
            true
        ));
        // Bit strings take no backslash escapes, even without standard_conforming_strings.
        for prefix in ["b", "X"] {
            let text = format!("select {prefix}'\\'{} + 'x'", " + 1".repeat(n));
            assert!(too_long(&text, false), "{prefix}");
        }
        // A vertical tab is space (`scan.l`'s `space`), and a literal continued on the next
        // line keeps its own escapes.
        assert!(too_long(
            &format!("select t.and{}", " + t.\x0band".repeat(n)),
            true
        ));
        let continued = format!("select b'1'\n'\\'{} + 'x'", " + 1".repeat(n));
        assert!(too_long(&continued, false));
        // A national string follows the setting like a plain one.
        assert!(!too_long(
            &format!("select n'\\'{} + 'x'", " + 1".repeat(n)),
            false
        ));
    }
}

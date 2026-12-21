//! A bound on operator chains, read from the text before the grammar sees it.
//!
//! Postgres's grammar parses `1 + 1 + ...` at any length into a tree as deep as the chain, and
//! only its analyser's stack check stops it (`54001` at about 8,200 terms on a default
//! `max_stack_depth`). libpg_query serialises that tree recursively, and in time quadratic in
//! its depth, before any Rust code can measure it: a million-term chain overflows the stack in
//! C. So the text is lexed first, as Postgres's scanner would split it, and a statement whose
//! operators could nest deeper than [`MAX_CHAIN`] is refused with `54001` unparsed.
//!
//! The estimate counts every operator token and operator keyword between the separators that
//! end a chain (`,`, `;`, `AND`, `OR`, and `WHEN`, `THEN`, `ELSE` inside a `CASE`), summed over
//! the brackets and `CASE` levels enclosing it. It over-counts (a sibling `x = 1` adds as much
//! as a nested one) and never under-counts a chain, so it can only refuse a statement that has
//! more than [`MAX_CHAIN`] operators in one bracket level, which Postgres refuses long before.

/// The most operators one nesting path may hold before the statement is refused unparsed:
/// over twice the chain Postgres's analyser accepts, so it never decides an answer Postgres
/// gives, and well inside what libpg_query serialises on [`crate::STACK_BYTES`].
pub const MAX_CHAIN: usize = 20_000;

/// Keywords that are operators in an expression (`a_expr` in `gram.y`).
const OPERATOR_WORDS: [&str; 14] = [
    "is", "not", "like", "ilike", "similar", "between", "in", "collate", "at", "operator",
    "isnull", "notnull", "escape", "overlaps",
];

/// Keywords that end a chain at the current level.
const SEPARATOR_WORDS: [&str; 5] = ["and", "or", "when", "then", "else"];

/// Whether `c` may continue an identifier (`ident_cont` in `scan.l`).
fn ident_cont(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80
}

/// Whether `c` may start an identifier (`ident_start` in `scan.l`).
fn ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

/// Whether `c` is an operator character (`op_chars` in `scan.l`).
fn op_char(c: u8) -> bool {
    b"~!@#^&|`?+-*/%<>=".contains(&c)
}

/// The end of a quoted literal opened at `p` (the quote), with `''` doubling and, when
/// `backslash`, backslash escapes. A literal left open ends the text.
fn quoted(b: &[u8], mut p: usize, quote: u8, backslash: bool) -> usize {
    p += 1;
    while p < b.len() {
        match b[p] {
            b'\\' if backslash => p += 2,
            c if c == quote => {
                if b.get(p + 1) == Some(&quote) {
                    p += 2;
                } else {
                    return p + 1;
                }
            }
            _ => p += 1,
        }
    }
    b.len()
}

/// The end of a `/* */` comment opened at `p`; comments nest.
fn block_comment(b: &[u8], mut p: usize) -> usize {
    let mut depth = 0usize;
    while p < b.len() {
        if b[p..].starts_with(b"/*") {
            depth += 1;
            p += 2;
        } else if b[p..].starts_with(b"*/") {
            depth -= 1;
            p += 2;
            if depth == 0 {
                return p;
            }
        } else {
            p += 1;
        }
    }
    b.len()
}

/// The end of a dollar-quoted literal whose opening `$tag$` starts at `p`, or `None` when `p`
/// opens no tag (a parameter `$1`, or a lone `$`).
fn dollar_quoted(b: &[u8], p: usize) -> Option<usize> {
    let mut q = p + 1;
    if b.get(q).is_some_and(|c| ident_start(*c)) {
        while b.get(q).is_some_and(|c| ident_cont(*c) && *c != b'$') {
            q += 1;
        }
    }
    if b.get(q) != Some(&b'$') {
        return None;
    }
    let tag = &b[p..=q];
    let body = q + 1;
    Some(
        b[body..]
            .windows(tag.len())
            .position(|w| w == tag)
            .map_or(b.len(), |i| body + i + tag.len()),
    )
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

/// Whether some nesting path of `sql` holds more than [`MAX_CHAIN`] operators.
///
/// The lexer must never end a literal or comment later than Postgres's scanner (`scan.l`), nor
/// read a separator where Postgres reads a name: either would hide operators from the count.
pub(crate) fn too_long(sql: &str, standard_conforming_strings: bool) -> bool {
    let b = sql.as_bytes();
    // Every operator takes at least two bytes with its operand.
    if b.len() <= 2 * MAX_CHAIN {
        return false;
    }
    let mut l = Levels {
        open: Vec::new(),
        top: 0,
        total: 0,
    };
    let mut p = 0usize;
    // The last token was `.`: a keyword after it is a name (`attr_name: ColLabel`).
    let mut after_dot = false;
    while p < b.len() {
        let c = b[p];
        let dot = std::mem::take(&mut after_dot);
        match c {
            c if c.is_ascii_whitespace() => {
                after_dot = dot;
                p += 1;
            }
            b'\'' => p = quoted(b, p, b'\'', !standard_conforming_strings),
            b'"' => p = quoted(b, p, b'"', false),
            b'-' if b.get(p + 1) == Some(&b'-') => {
                // A line comment ends at either newline character (`non_newline`).
                after_dot = dot;
                p = b[p..]
                    .iter()
                    .position(|c| *c == b'\n' || *c == b'\r')
                    .map_or(b.len(), |i| p + i);
            }
            b'/' if b.get(p + 1) == Some(&b'*') => {
                after_dot = dot;
                p = block_comment(b, p);
            }
            b'.' => {
                after_dot = true;
                p += 1;
            }
            b'$' => match dollar_quoted(b, p) {
                Some(end) => p = end,
                None => p += 1,
            },
            b'(' | b'[' => {
                l.push(c);
                p += 1;
            }
            b')' => {
                l.pop(b'(');
                p += 1;
            }
            b']' => {
                l.pop(b'[');
                p += 1;
            }
            b',' | b';' => {
                l.separate();
                p += 1;
            }
            b':' if b.get(p + 1) == Some(&b':') => {
                if l.op() {
                    return true;
                }
                p += 2;
            }
            c if op_char(c) => {
                if l.op() {
                    return true;
                }
                // An operator is one token however long, but each counts: `- -1` nests.
                p += 1;
            }
            c if ident_start(c) => {
                let start = p;
                while p < b.len() && ident_cont(b[p]) {
                    p += 1;
                }
                if word_ends_chain(&mut l, &sql[start..p], b, &mut p, dot) {
                    return true;
                }
            }
            _ => p += 1,
        }
    }
    false
}

/// Reads the word ending at `*p`: a literal prefix, a bracket keyword, a separator or an
/// operator. Returns whether the count passed the bound.
fn word_ends_chain(l: &mut Levels, word: &str, b: &[u8], p: &mut usize, dot: bool) -> bool {
    let prefix = match word.as_bytes() {
        [c] if b.get(*p) == Some(&b'\'') => c.to_ascii_lowercase(),
        _ => 0,
    };
    if prefix == b'e' {
        *p = quoted(b, *p, b'\'', true);
    } else if prefix == b'b' || prefix == b'x' {
        // Bit strings (`xbinside`, `xhinside`) take no escapes, whatever the setting.
        *p = quoted(b, *p, b'\'', false);
    } else if dot {
        // A name after `.`, whatever the word.
    } else if word.eq_ignore_ascii_case("case") {
        l.push(b'c');
    } else if word.eq_ignore_ascii_case("end") {
        l.pop(b'c');
    } else if SEPARATOR_WORDS.iter().any(|w| word.eq_ignore_ascii_case(w)) {
        l.separate();
    } else if OPERATOR_WORDS.iter().any(|w| word.eq_ignore_ascii_case(w)) {
        return l.op();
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
        let ops = "+".repeat(3 * MAX_CHAIN);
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
        let escaped = format!("select '\\' {ops} '");
        assert!(!too_long(&escaped, false));
        assert!(too_long(&escaped, true));
        // A parameter is not a dollar quote; an unterminated literal or comment ends the text.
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
        // A national string follows the setting like a plain one.
        assert!(!too_long(
            &format!("select n'\\'{} + 'x'", " + 1".repeat(n)),
            false
        ));
    }
}

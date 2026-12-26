//! Parsing with Postgres's errors.

pub use pg_query::protobuf::RawStmt;

use crate::error::{SqlError, SqlResult, SqlState};
use crate::ffi;

/// The SQLSTATE of a message the grammar raised: `42601` unless the grammar's `ereport`
/// gives another code for that message (`scan.l`, `gram.y`). `parser.c` raises the scanner's
/// Unicode messages as `42601`, so `22025` is only the scanner's.
fn grammar_code(message: &str, from_scanner: bool) -> SqlState {
    if from_scanner && message == "invalid Unicode escape" {
        return SqlState(*b"22025");
    }
    const OTHER: &[(&str, &[u8; 5])] = &[
        (
            "unsafe use of string constant with Unicode escapes",
            b"0A000",
        ),
        ("UNIQUE predicate is not yet implemented", b"0A000"),
        ("MATCH PARTIAL not yet implemented", b"0A000"),
        ("a column list with ", b"0A000"),
        ("CREATE SCHEMA IF NOT EXISTS cannot", b"0A000"),
        ("frame ", b"42P20"),
        ("precision for type float must be", b"22023"),
        ("unrecognized JSON encoding", b"22023"),
        (
            "only string constants are supported in JSON_TABLE",
            b"0A000",
        ),
        ("invalid Unicode surrogate pair", b"42601"),
    ];
    // `processCASbits` names the kind of constraint first.
    if message.contains(" constraints cannot be marked ") {
        return SqlState::FEATURE_NOT_SUPPORTED;
    }
    OTHER
        .iter()
        .find(|(m, _)| message.starts_with(m))
        .map_or(SqlState::SYNTAX_ERROR, |(_, c)| SqlState(**c))
}

/// The hint the grammar gives with a message: an invalid Unicode escape names the forms of
/// the string it was in, an `E''` string's from the scanner or a `U&''` string's from
/// `parser.c`.
fn grammar_hint(message: &str, from_scanner: bool) -> Option<&'static str> {
    (message == "invalid Unicode escape").then_some(if from_scanner {
        "Unicode escapes must be \\uXXXX or \\UXXXXXXXX."
    } else {
        "Unicode escapes must be \\XXXX or \\+XXXXXX."
    })
}

/// Parses `sql` into its statements.
pub fn parse(sql: &str, standard_conforming_strings: bool) -> SqlResult<Vec<RawStmt>> {
    if crate::chain::too_long(sql, standard_conforming_strings) {
        return Err(SqlError::stack_depth());
    }
    match ffi::parse(sql, standard_conforming_strings) {
        Ok(r) => Ok(r.stmts),
        Err(e) if e.too_deep => Err(SqlError::stack_depth()),
        Err(e) => Err(SqlError {
            context: None,
            code: grammar_code(&e.message, e.from_scanner),
            position: u32::try_from(e.cursorpos).ok().filter(|p| *p > 0),
            hint: grammar_hint(&e.message, e.from_scanner).map(str::to_string),
            message: e.message,
            detail: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syntax_errors_carry_code_and_position() {
        let e = parse("SELEC 1", true).unwrap_err();
        assert_eq!(e.code, SqlState::SYNTAX_ERROR);
        assert_eq!(e.message, "syntax error at or near \"SELEC\"");
        assert_eq!(e.position, Some(1));
        assert_eq!(parse("SELECT 1; SELECT 2", true).unwrap().len(), 2);
        assert_eq!(
            grammar_code("frame start cannot be UNBOUNDED FOLLOWING", false),
            SqlState(*b"42P20")
        );
    }

    #[test]
    fn chains_past_the_bound_are_refused_unparsed() {
        // Postgres refuses past about 8,200 terms; libpg_query would overflow the stack in C
        // serialising a million, so the text bound must answer first.
        let e = parse(
            &format!("select {}", vec!["1"; 1_000_000].join(" + ")),
            true,
        )
        .unwrap_err();
        assert_eq!(e.code, SqlState(*b"54001"));
        assert_eq!(e.message, "stack depth limit exceeded");
    }
}

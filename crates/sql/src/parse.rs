//! Parsing with Postgres's errors.

use pg_query::protobuf::RawStmt;

use crate::error::{SqlError, SqlResult, SqlState};
use crate::ffi;

/// The SQLSTATE of a message the grammar raised: `42601` unless the grammar's `ereport`
/// gives another code for that message (`scan.l`, `gram.y`).
fn grammar_code(message: &str) -> SqlState {
    const OTHER: &[(&str, &[u8; 5])] = &[
        ("invalid Unicode escape", b"22025"),
        (
            "unsafe use of string constant with Unicode escapes",
            b"0A000",
        ),
        ("UNIQUE predicate is not yet implemented", b"0A000"),
        ("frame ", b"42P20"),
        ("precision for type float must be", b"22023"),
        ("unrecognized JSON encoding", b"22023"),
        (
            "only string constants are supported in JSON_TABLE",
            b"0A000",
        ),
        ("invalid Unicode surrogate pair", b"42601"),
    ];
    OTHER
        .iter()
        .find(|(m, _)| message.starts_with(m))
        .map_or(SqlState::SYNTAX_ERROR, |(_, c)| SqlState(**c))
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
            code: grammar_code(&e.message),
            position: u32::try_from(e.cursorpos).ok().filter(|p| *p > 0),
            message: e.message,
            detail: None,
            hint: None,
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
            grammar_code("frame start cannot be UNBOUNDED FOLLOWING"),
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

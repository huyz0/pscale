//! The one call into libpg_query's C parser.
//!
//! `pg_query::parse` drops the error's cursor position, which Postgres reports and FR-W3 asks
//! for, and offers no parser options (`standard_conforming_strings`). So this module calls
//! `pg_query_parse_protobuf_opts`, which `pg_query` links in, with the layout of
//! `libpg_query/pg_query.h` 17-6.x, and decodes the protobuf with `pg_query`'s own types.

use std::ffi::{CStr, CString, c_char, c_int};

use pg_query::protobuf::{ParseResult, ScanResult, ScanToken};
use prost::Message;

/// `PgQueryError` from `pg_query.h`.
#[repr(C)]
struct PgQueryError {
    message: *mut c_char,
    funcname: *mut c_char,
    filename: *mut c_char,
    lineno: c_int,
    cursorpos: c_int,
    context: *mut c_char,
}

/// `PgQueryProtobuf` from `pg_query.h`.
#[repr(C)]
struct PgQueryProtobuf {
    len: usize,
    data: *mut c_char,
}

/// `PgQueryProtobufParseResult` from `pg_query.h`.
#[repr(C)]
struct PgQueryProtobufParseResult {
    parse_tree: PgQueryProtobuf,
    stderr_buffer: *mut c_char,
    error: *mut PgQueryError,
}

/// `PgQueryScanResult` from `pg_query.h`.
#[repr(C)]
struct PgQueryScanResult {
    pbuf: PgQueryProtobuf,
    stderr_buffer: *mut c_char,
    error: *mut PgQueryError,
}

/// `PG_QUERY_DISABLE_STANDARD_CONFORMING_STRINGS` from `pg_query.h`.
const DISABLE_STANDARD_CONFORMING_STRINGS: c_int = 32;

#[allow(unsafe_code)]
unsafe extern "C" {
    fn pg_query_parse_protobuf_opts(
        input: *const c_char,
        parser_options: c_int,
    ) -> PgQueryProtobufParseResult;
    fn pg_query_free_protobuf_parse_result(result: PgQueryProtobufParseResult);
    /// `csrc/scan.c`: `pg_query_scan` under the given `standard_conforming_strings`.
    fn pscale_sql_scan(input: *const c_char, scs: bool) -> PgQueryScanResult;
    fn pg_query_free_scan_result(result: PgQueryScanResult);
}

/// Postgres's scanner tokens for `sql`, or `None` where the scanner rejects it.
#[allow(unsafe_code)]
pub(crate) fn scan(sql: &str, standard_conforming_strings: bool) -> Option<Vec<ScanToken>> {
    let input = CString::new(sql).ok()?;
    // SAFETY: `input` is a NUL-terminated string that outlives the call; the function only
    // reads it and returns an owned result that is freed below exactly once.
    let result = unsafe { pscale_sql_scan(input.as_ptr(), standard_conforming_strings) };
    let tokens = if result.error.is_null() && !result.pbuf.data.is_null() {
        // SAFETY: on success `data` points to `len` initialised bytes owned by the result,
        // valid until it is freed; the slice does not outlive this block.
        let bytes = unsafe {
            std::slice::from_raw_parts(result.pbuf.data.cast::<u8>().cast_const(), result.pbuf.len)
        };
        // A flat list of tokens: decoding it does not recurse.
        ScanResult::decode(bytes).ok().map(|r| r.tokens)
    } else {
        None
    };
    // SAFETY: `result` came from `pscale_sql_scan` and is not used after this.
    unsafe { pg_query_free_scan_result(result) };
    tokens
}

/// What the C parser reported for a statement it rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawError {
    /// The primary message.
    pub message: String,
    /// Postgres's 1-based character position, 0 when none.
    pub cursorpos: i32,
    /// The tree nests deeper than [`crate::MAX_TREE_DEPTH`]: Postgres's `54001`.
    pub too_deep: bool,
    /// Raised by the scanner (`scan.l`), not the grammar or `parser.c`, which reuse some of its
    /// messages with another SQLSTATE.
    pub from_scanner: bool,
}

/// Parses `sql` with Postgres 17's grammar into `pg_query`'s protobuf AST.
#[allow(unsafe_code)]
pub(crate) fn parse(sql: &str, standard_conforming_strings: bool) -> Result<ParseResult, RawError> {
    let input = CString::new(sql).map_err(|e| RawError {
        // Postgres's own message for a NUL in the text (pq_getmsgstring is stricter still).
        message: "invalid byte sequence for encoding \"UTF8\": 0x00".to_string(),
        cursorpos: i32::try_from(sql[..e.nul_position()].chars().count() + 1).unwrap_or(0),
        too_deep: false,
        from_scanner: false,
    })?;
    let options = if standard_conforming_strings {
        0
    } else {
        DISABLE_STANDARD_CONFORMING_STRINGS
    };
    // SAFETY: `input` is a NUL-terminated string that outlives the call; the function only
    // reads it and returns an owned result that is freed below exactly once.
    let result = unsafe { pg_query_parse_protobuf_opts(input.as_ptr(), options) };
    let outcome = read(&result);
    // SAFETY: `result` came from `pg_query_parse_protobuf_opts` and is not used after this.
    unsafe { pg_query_free_protobuf_parse_result(result) };
    outcome
}

/// Copies what the C result holds into owned Rust values.
#[allow(unsafe_code)]
fn read(result: &PgQueryProtobufParseResult) -> Result<ParseResult, RawError> {
    if !result.error.is_null() {
        // SAFETY: a non-null `error` points to a `PgQueryError` libpg_query filled in, valid
        // until the result is freed.
        let error = unsafe { &*result.error };
        let message = if error.message.is_null() {
            String::new()
        } else {
            // SAFETY: `message` is a NUL-terminated string owned by the error.
            unsafe { CStr::from_ptr(error.message) }
                .to_string_lossy()
                .into_owned()
        };
        // SAFETY: `filename`, when set, is a NUL-terminated string owned by the error.
        let from_scanner = !error.filename.is_null()
            && unsafe { CStr::from_ptr(error.filename) }
                .to_bytes()
                .ends_with(b"scan.l");
        return Err(RawError {
            message,
            cursorpos: error.cursorpos,
            too_deep: false,
            from_scanner,
        });
    }
    let data = result.parse_tree.data.cast::<u8>().cast_const();
    let bytes: &[u8] = if data.is_null() || result.parse_tree.len == 0 {
        &[]
    } else {
        // SAFETY: on success `data` points to `len` initialised bytes owned by the result,
        // valid until it is freed; the slice does not outlive this function.
        unsafe { std::slice::from_raw_parts(data, result.parse_tree.len) }
    };
    // Decoding recurses once per nested message: measure first, without recursion.
    if crate::depth::exceeds(bytes, crate::MAX_TREE_DEPTH) {
        return Err(RawError {
            message: "stack depth limit exceeded".to_string(),
            cursorpos: 0,
            too_deep: true,
            from_scanner: false,
        });
    }
    ParseResult::decode(bytes).map_err(|e| RawError {
        message: format!("could not decode the parse tree: {e}"),
        cursorpos: 0,
        too_deep: false,
        from_scanner: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_reports_cursor_positions() {
        let ok = parse("SELECT 1", true).unwrap();
        assert_eq!(ok.stmts.len(), 1);
        let err = parse("SELECT 1 FORM t", true).unwrap_err();
        assert_eq!(err.message, "syntax error at or near \"t\"");
        assert_eq!(err.cursorpos, 15);
        let nul = parse("SELECT 1\0", true).unwrap_err();
        assert_eq!(nul.cursorpos, 9);
        assert!(parse("", true).unwrap().stmts.is_empty());
    }

    #[test]
    fn standard_conforming_strings_changes_backslashes() {
        let on = parse(r"SELECT 'a\'", true).unwrap();
        assert_eq!(on.stmts.len(), 1);
        assert!(parse(r"SELECT 'a\'", false).is_err());
    }
}

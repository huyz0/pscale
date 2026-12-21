//! The one call into libpg_query's C parser.
//!
//! `pg_query::parse` drops the error's cursor position, which Postgres reports and FR-W3 asks
//! for, and offers no parser options (`standard_conforming_strings`). So this module calls
//! `csrc/write.c`'s `pscale_sql_parse`, libpg_query's `pg_query_parse_protobuf_opts` writing the
//! protobuf straight from Postgres's nodes, with the layout of `libpg_query/pg_query.h` 17-6.x,
//! and decodes the protobuf with `pg_query`'s own types.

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
    /// libpg_query's own parse and pack, which the tests compare `pscale_sql_parse` with.
    #[cfg(test)]
    fn pg_query_parse_protobuf_opts(
        input: *const c_char,
        parser_options: c_int,
    ) -> PgQueryProtobufParseResult;
    /// `csrc/write.c`: `pg_query_parse_protobuf_opts` writing the bytes straight from the
    /// nodes into a buffer of the calling thread, kept until its next call; `depth` is the
    /// tree's message nesting.
    fn pscale_sql_parse(
        input: *const c_char,
        parser_options: c_int,
        depth: *mut u32,
    ) -> PgQueryProtobufParseResult;
    /// Frees a `pscale_sql_parse` result, leaving the thread's buffer.
    fn pscale_sql_parse_free(result: PgQueryProtobufParseResult);
    #[cfg(test)]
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
    let mut depth = 0u32;
    // SAFETY: as above; `depth` is a valid place for the call to write.
    let result = unsafe { pscale_sql_parse(input.as_ptr(), options, &raw mut depth) };
    let outcome = read(&result, depth as usize);
    // SAFETY: `result` came from `pscale_sql_parse` and is not used after this; the bytes
    // were decoded into owned values before the thread can call it again.
    unsafe { pscale_sql_parse_free(result) };
    outcome
}

/// Copies what the C result holds into owned Rust values.
#[allow(unsafe_code)]
fn read(result: &PgQueryProtobufParseResult, depth: usize) -> Result<ParseResult, RawError> {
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
    // Decoding recurses once per nested message: the writer measured the nesting.
    if depth > crate::MAX_TREE_DEPTH {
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

    /// The encoded parse tree of `sql` from libpg_query's packer or this crate's writer, with
    /// the nesting the writer measured.
    #[allow(unsafe_code)]
    fn bytes(sql: &str, ours: bool) -> Option<(Vec<u8>, usize)> {
        let input = CString::new(sql).ok()?;
        let mut depth = 0u32;
        let result = if ours {
            // SAFETY: as in `parse`.
            unsafe { pscale_sql_parse(input.as_ptr(), 0, &raw mut depth) }
        } else {
            // SAFETY: as in `parse`.
            unsafe { pg_query_parse_protobuf_opts(input.as_ptr(), 0) }
        };
        let out = (result.error.is_null() && !result.parse_tree.data.is_null()).then(|| {
            // SAFETY: as in `read`.
            unsafe {
                std::slice::from_raw_parts(
                    result.parse_tree.data.cast::<u8>().cast_const(),
                    result.parse_tree.len,
                )
            }
            .to_vec()
        });
        if ours {
            // SAFETY: the result is freed once and not used after.
            unsafe { pscale_sql_parse_free(result) };
        } else {
            // SAFETY: the result is freed once and not used after.
            unsafe { pg_query_free_protobuf_parse_result(result) };
        }
        out.map(|b| (b, depth as usize))
    }

    /// The nesting `crate::depth` measures in libpg_query's bytes.
    fn scanned_depth(b: &[u8]) -> usize {
        (1..).find(|&d| !crate::depth::exceeds(b, d)).unwrap()
    }

    /// The writer's bytes decode to the tree libpg_query's packer encodes, and its nesting is
    /// the one measured in libpg_query's bytes, for every statement of every corpus (the
    /// ported regression suite's included) but the depth corpus, whose nesting needs the
    /// documented parse stack; the depth oracle runs it through the writer there.
    #[test]
    fn writer_encodes_libpg_querys_tree() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .chain(std::fs::read_dir(dir.join("regress")).unwrap())
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "sql"))
            .filter(|p| p.file_name().is_some_and(|n| n != "depth.sql"))
            .collect();
        files.sort();
        let (mut same, mut rejected, mut exact) = (0, 0, 0);
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for sql in text
                .split("\n--#")
                .map(|s| s.split_once('\n').map_or(s, |(_, b)| b))
            {
                match (bytes(sql, true), bytes(sql, false)) {
                    (Some((a, depth)), Some((b, _))) => {
                        let ours = ParseResult::decode(a.as_slice()).unwrap();
                        let theirs = ParseResult::decode(b.as_slice()).unwrap();
                        assert!(ours == theirs, "{}: {sql}", f.display());
                        // The scan over-counts a string that reads as a message, never under-counts.
                        let scanned = scanned_depth(&b);
                        assert!(depth <= scanned, "{}: {sql}", f.display());
                        // A string read as a message adds one level at most, so the writer
                        // under-counts nowhere by more than that, and most statements agree.
                        assert!(depth + 1 >= scanned, "{}: {sql}", f.display());
                        exact += usize::from(depth == scanned);
                        same += 1;
                    }
                    (None, None) => rejected += 1,
                    _ => panic!("{}: one packer failed: {sql}", f.display()),
                }
            }
        }
        assert!(
            same > 5_000 && exact * 2 > same,
            "{same} statements compared ({exact} exact), {rejected} rejected"
        );
    }

    /// The nesting counts every non-empty message, the result itself as one.
    #[test]
    fn writer_counts_nesting() {
        // ParseResult, RawStmt, Node, SelectStmt, Node, ResTarget, Node, A_Const, Integer.
        assert_eq!(bytes("select 1", true).unwrap().1, 9);
        // Integer 0 is an empty message: it does not count.
        assert_eq!(bytes("select 0", true).unwrap().1, 8);
        assert_eq!(bytes("", true).unwrap().1, 1);
    }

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

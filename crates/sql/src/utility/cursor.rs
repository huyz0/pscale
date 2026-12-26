//! Cursors (`DECLARE`, `FETCH`, `MOVE`, `CLOSE`) and statements prepared in SQL (`PREPARE`, `EXECUTE`,
//! `DEALLOCATE`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    DeclareCursorStmt, ExecuteStmt, FetchDirection, FetchStmt, Node, PrepareStmt, SelectStmt, Token,
};

use super::copy::Part;
use super::define::{column_type, type_schema};
use crate::bind::inner;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ffi;
use crate::types::SqlType;

/// `DECLARE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declare {
    /// The cursor's name.
    pub name: String,
    /// `SCROLL`, or `NO SCROLL`, if either was said.
    pub scroll: Option<bool>,
    /// `WITH HOLD`.
    pub hold: bool,
    /// `BINARY`.
    pub binary: bool,
    /// Its query.
    pub query: Part,
}

/// Where a `FETCH` goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Towards {
    /// So many rows on.
    Forward,
    /// So many back.
    Backward,
    /// To the row of that number, counted from the end if it is negative.
    Absolute,
    /// To the row so many on.
    Relative,
}

/// `FETCH` or `MOVE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetch {
    /// The cursor's name.
    pub name: String,
    /// Where it goes.
    pub towards: Towards,
    /// How far; [`Fetch::ALL`] is to the end.
    pub count: i64,
    /// `MOVE`: no row is given.
    pub moves: bool,
}

impl Fetch {
    /// `FETCH_ALL`.
    pub const ALL: i64 = i64::MAX;
}

/// `PREPARE`.
#[derive(Clone, Debug, PartialEq)]
pub struct Prepare {
    /// The statement's name.
    pub name: String,
    /// Its parameters' types, as far as they are said, or the error of one.
    pub types: SqlResult<Vec<SqlType>>,
    /// The schemas in which those are looked for, where that is written, each with the error if there
    /// is none, which comes first.
    pub schemas: Vec<(String, SqlError)>,
    /// What is prepared.
    pub statement: Part,
}

/// `EXECUTE`.
#[derive(Clone, Debug, PartialEq)]
pub struct Execute {
    /// The statement's name.
    pub name: String,
    /// The values it is given, if any.
    pub values: Option<Given>,
}

/// The values of an `EXECUTE`.
#[derive(Clone, Debug, PartialEq)]
pub struct Given {
    /// As parsed. Their locations are in a text that is not kept.
    pub(crate) parsed: Vec<Node>,
    /// As written, with commas between them.
    pub(crate) text: Part,
}

impl Given {
    /// How many there are.
    #[allow(clippy::len_without_is_empty)] // none is `None`
    pub fn len(&self) -> usize {
        self.parsed.len()
    }
}

/// `CURSOR_OPT_*`.
const BINARY: i32 = 0x1;
const SCROLL: i32 = 0x2;
const NO_SCROLL: i32 = 0x4;
const INSENSITIVE: i32 = 0x8;
const ASENSITIVE: i32 = 0x10;
const HOLD: i32 = 0x20;

fn named(name: &str, code: SqlState, what: &str) -> SqlResult<String> {
    if name.is_empty() {
        let e = format!("invalid {what} name: must not be empty");
        return Err(SqlError::new(code, e));
    }
    Ok(name.to_string())
}

fn cursor(name: &str) -> SqlResult<String> {
    named(name, SqlState::INVALID_CURSOR_NAME, "cursor")
}

fn statement(name: &str) -> SqlResult<String> {
    let code = SqlState::INVALID_PSTATEMENT_DEFINITION;
    named(name, code, "statement")
}

/// What follows the first `token` that is in no parentheses within `text`, the statement that begins
/// `before` characters into its query; `token` itself is of a word of the statement's own grammar.
pub(super) fn after(text: &str, before: usize, token: Token) -> SqlResult<Part> {
    let word = if token == Token::As { "as" } else { "for" };
    if let Some(from) = after_word(text, word) {
        return Ok(piece(text, before, from, text.len()));
    }
    let mut depth = 0;
    let tokens = ffi::scan(text, true).unwrap_or_default();
    let found = tokens.iter().find(|t| {
        depth += i32::from(t.token == Token::Ascii40 as i32);
        depth -= i32::from(t.token == Token::Ascii41 as i32);
        depth == 0 && t.token == token as i32
    });
    let from = found.map_or(text.len(), |t| t.end as usize);
    Ok(piece(text, before, from, text.len()))
}

/// [`after`] a word, as far as what comes before it is of plain names, numbers and types alone:
/// Postgres's scanner would read all of the statement.
fn after_word(text: &str, word: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let (mut at, mut depth) = (0, 0);
    while let Some(b) = bytes.get(at) {
        match b {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'_' | b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => {
                let end = |b: &u8| !(b.is_ascii_alphanumeric() || *b == b'_');
                let len = bytes[at..].iter().position(end)?;
                // What could go on with the word, or make it another thing.
                if matches!(bytes[at + len], b'$' | b'\'' | b'"' | b'&' | 0x80..) {
                    return None;
                }
                at += len;
                if depth == 0 && bytes[at - len..at].eq_ignore_ascii_case(word.as_bytes()) {
                    return Some(at);
                }
                continue;
            }
            b' ' | b'\t' | b'\n' | b'\r' | b',' | b'.' | b'[' | b']' => {}
            _ => return None,
        }
        at += 1;
    }
    None
}

pub(super) fn piece(text: &str, before: usize, from: usize, to: usize) -> Part {
    Part {
        text: text[from..to].to_string(),
        before: (before + text[..from].chars().count()) as u32,
    }
}

/// The characters of `sql` before `text`, a part of it.
pub(super) fn before(sql: &str, text: &str) -> usize {
    sql[..text.as_ptr() as usize - sql.as_ptr() as usize]
        .chars()
        .count()
}

/// Whether a query of its `WITH` writes.
fn writes(s: &SelectStmt) -> bool {
    let queries = s.with_clause.iter().flat_map(|w| &w.ctes);
    let mut writes = queries.filter_map(|q| match inner(q) {
        Some(N::CommonTableExpr(q)) => q.ctequery.as_deref().and_then(inner),
        _ => None,
    });
    writes.any(|q| !matches!(q, N::SelectStmt(_)))
}

/// The clause by which the query, or what it is made of, locks rows.
fn locks(s: &SelectStmt) -> Option<&'static str> {
    use pg_query::protobuf::LockClauseStrength as L;
    let clause = s.locking_clause.first().and_then(inner)?;
    let N::LockingClause(clause) = clause else {
        return None;
    };
    Some(match L::try_from(clause.strength) {
        Ok(L::LcsForkeyshare) => "FOR KEY SHARE",
        Ok(L::LcsForshare) => "FOR SHARE",
        Ok(L::LcsFornokeyupdate) => "FOR NO KEY UPDATE",
        _ => "FOR UPDATE",
    })
}

/// `transformDeclareCursorStmt`, for the statement `text` of the query `sql`.
pub(super) fn declare(sql: &str, text: &str, d: &DeclareCursorStmt) -> SqlResult<Declare> {
    let has = |option: i32| d.options & option != 0;
    let definition = SqlState::INVALID_CURSOR_DEFINITION;
    for (a, b, names) in [
        (SCROLL, NO_SCROLL, "SCROLL and NO SCROLL"),
        (ASENSITIVE, INSENSITIVE, "ASENSITIVE and INSENSITIVE"),
    ] {
        if has(a) && has(b) {
            let e = format!("cannot specify both {names}");
            return Err(SqlError::new(definition, e));
        }
    }
    let query = d.query.as_deref().and_then(inner);
    let locks = match query {
        Some(N::SelectStmt(s)) => {
            if writes(s) {
                let e = "DECLARE CURSOR must not contain data-modifying statements in WITH";
                return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
            }
            locks(s)
        }
        _ => None,
    };
    if let Some(locks) = locks {
        let refused = |code, e: String, detail| Err(SqlError::new(code, e).with_detail(detail));
        let unsupported = SqlState::FEATURE_NOT_SUPPORTED;
        if has(HOLD) {
            let e = format!("DECLARE CURSOR WITH HOLD ... {locks} is not supported");
            return refused(unsupported, e, "Holdable cursors must be READ ONLY.");
        }
        if has(SCROLL) {
            let e = format!("DECLARE SCROLL CURSOR ... {locks} is not supported");
            return refused(unsupported, e, "Scrollable cursors must be READ ONLY.");
        }
        if has(INSENSITIVE) {
            let e = format!("DECLARE INSENSITIVE CURSOR ... {locks} is not valid");
            return refused(definition, e, "Insensitive cursors must be READ ONLY.");
        }
    }
    let said = has(SCROLL) || has(NO_SCROLL);
    Ok(Declare {
        name: d.portalname.clone(),
        // What it locks is fetched once.
        scroll: (said || locks.is_some()).then(|| has(SCROLL)),
        hold: has(HOLD),
        binary: has(BINARY),
        query: after(text, before(sql, text), Token::For)?,
    })
}

pub(super) fn fetch(f: &FetchStmt) -> SqlResult<Fetch> {
    Ok(Fetch {
        name: cursor(&f.portalname)?,
        towards: match FetchDirection::try_from(f.direction) {
            Ok(FetchDirection::FetchBackward) => Towards::Backward,
            Ok(FetchDirection::FetchAbsolute) => Towards::Absolute,
            Ok(FetchDirection::FetchRelative) => Towards::Relative,
            _ => Towards::Forward,
        },
        count: f.how_many,
        moves: f.ismove,
    })
}

/// `PREPARE`, the statement `text` of the query `sql`.
pub(super) fn prepare(sql: &str, text: &str, p: &PrepareStmt) -> SqlResult<Prepare> {
    let one = |n| match inner(n) {
        Some(N::TypeName(t)) => match column_type(Some(t), sql)? {
            Some(ty) => Ok(ty),
            None => Err(SqlError::unsupported("a parameter of this type")),
        },
        _ => Err(SqlError::internal("a parameter without a type")),
    };
    let schema = |n| match inner(n) {
        Some(N::TypeName(t)) => type_schema(Some(t), sql),
        _ => None,
    };
    let schemas = p.argtypes.iter().filter_map(schema);
    Ok(Prepare {
        name: statement(&p.name)?,
        schemas: schemas.map(|(s, e)| (s.to_string(), e)).collect(),
        types: p.argtypes.iter().map(one).collect(),
        statement: after(text, before(sql, text), Token::As)?,
    })
}

/// `EXECUTE`, the statement `text` of the query `sql`.
pub(super) fn execute(sql: &str, text: &str, e: &ExecuteStmt) -> SqlResult<Execute> {
    let text = || {
        // Only a quoted name and comments can have parentheses before the first or after the last.
        let plain = !["\"", "--", "/*"].iter().any(|s| text.contains(s));
        let (open, close) = if plain {
            (text.find('('), text.rfind(')'))
        } else {
            let tokens = ffi::scan(text, true).unwrap_or_default();
            let mut all = tokens.iter();
            let open = all.find(|t| t.token == Token::Ascii40 as i32);
            let close = all.rfind(|t| t.token == Token::Ascii41 as i32);
            let start = |t: &pg_query::protobuf::ScanToken| t.start as usize;
            (open.map(start), close.map(start))
        };
        let open = open.map_or(text.len(), |at| at + 1);
        let close = close.unwrap_or(text.len()).max(open);
        piece(text, before(sql, text), open, close)
    };
    Ok(Execute {
        name: e.name.clone(),
        values: (!e.params.is_empty()).then(|| Given {
            parsed: e.params.clone(),
            text: text(),
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `after` finds without the scanner is what it finds with it.
    #[test]
    fn a_word_is_found_as_the_scanner_finds_it() {
        let found = |sql: &str| after_word(sql, "as").map(|at| sql[at..].to_string());
        for (sql, rest) in [
            ("prepare a as select 1", Some(" select 1")),
            (
                "PREPARE x1 (int, numeric(3,2), text[]) AS\nselect 'as'",
                Some("\nselect 'as'"),
            ),
            ("prepare asx as(select 1)", Some("(select 1)")),
            // Left to the scanner.
            ("prepare \"as\" as select 1", None),
            ("prepare a /* as */ as select 1", None),
            ("prepare a -- as\n as select 1", None),
            ("prepare é as select 1", None),
            ("prepare aé as select 1", None),
            ("prepare a as", None),
            ("prepare a$as as select 1", None),
        ] {
            assert_eq!(found(sql).as_deref(), rest, "{sql}");
            if !sql.ends_with("as") {
                let scanned = after(sql, 0, Token::As).unwrap();
                assert!(sql.ends_with(&scanned.text) && scanned.text.contains("select"));
            }
        }
    }
}

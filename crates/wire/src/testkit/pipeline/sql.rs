//! The statements of Postgres's `libpq_pipeline` test program, recognised
//! by their text and evaluated over a few in-memory tables, with Postgres
//! 17's columns, tags, notices and errors.

use crate::engine::Field;
use crate::error::{PgError, Severity};

use super::super::statements::field;

/// `int4`, `int8`, `bool`, `text`, `numeric` and `interval`.
pub(super) const INT4: u32 = 23;
pub(super) const INT8: u32 = 20;
pub(super) const BOOL: u32 = 16;
pub(super) const TEXT: u32 = 25;
const NUMERIC: u32 = 1700;
const INTERVAL: u32 = 1186;
const VOID: u32 = 2278;

/// A value: numbers as numbers, everything else as its text.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum V {
    Null,
    I4(i32),
    I8(i64),
    Bool(bool),
    Text(String),
}

/// A table's columns: names and type OIDs.
pub(super) type Columns = Vec<(String, u32)>;

/// A constant or the n-th parameter.
#[derive(Clone, Copy, Debug)]
pub(super) enum Arg {
    Lit(i64),
    Param(usize),
}

/// What a statement does.
#[derive(Clone, Debug)]
pub(super) enum Kind {
    Begin,
    Commit,
    Rollback,
    Set,
    /// `SELECT n`.
    Const(i32),
    /// `SELECT $1`.
    Echo,
    /// `SELECT 0/0`: folded, so it fails when planned at `Bind`.
    DivZero,
    /// `SELECT generate_series(from, to)`.
    Series(i64, Arg),
    /// `SELECT repeat('xyzxz', 12)`.
    Repeat,
    /// `SELECT pg_catalog.pg_advisory_unlock(1,1)`: a warning and `f`.
    Unlock,
    /// `SELECT 1.0/g FROM generate_series(3, -1, -1) g`: three rows, then 22012.
    DivSeries,
    /// `SELECT $1, '42', $1::numeric, interval '1 sec'`.
    Four,
    /// `SELECT pg_sleep($1)`: waits, or ends with 57014 when cancelled.
    Sleep,
    /// `SELECT count(*) FROM pg_stat_activity WHERE pid = $1 AND ...`: by
    /// `state = $2`, or by `wait_event = $2` when true.
    Activity(bool),
    DropIfExists(String),
    /// A table and its columns; the first is unique when `unique`.
    Create {
        table: String,
        columns: Vec<(String, u32)>,
        unique: bool,
    },
    /// Values for the named columns (all when empty).
    Insert {
        table: String,
        columns: Vec<String>,
        values: Vec<Arg>,
        returning: bool,
    },
    /// `SELECT col FROM t`, or every column for `*`.
    SelectFrom(String, Option<String>),
    Declare(String),
    Fetch(String),
    CloseCursor(String),
}

impl Kind {
    pub(super) fn is_exit(&self) -> bool {
        matches!(self, Kind::Commit | Kind::Rollback)
    }

    /// Parameter types: declared, else what Postgres infers.
    pub(super) fn params(&self, declared: &[u32]) -> Vec<u32> {
        let n = match self {
            Kind::Echo | Kind::Four | Kind::Sleep => 1,
            Kind::Activity(_) => 2,
            Kind::Series(_, Arg::Param(_)) => 1,
            Kind::Insert { values, .. } => {
                values.iter().filter(|a| matches!(a, Arg::Param(_))).count()
            }
            _ => 0,
        };
        let infer = |i: usize| match self {
            Kind::Insert { table, .. } if table == "ppln_uniqviol" || i == 1 => INT8,
            Kind::Activity(_) if i == 1 => TEXT,
            _ => INT4,
        };
        (0..n.max(declared.len()))
            .map(|i| match declared.get(i) {
                Some(&t) if t != 0 => t,
                _ => infer(i),
            })
            .collect()
    }

    /// The result columns, `None` for a statement without rows.
    pub(super) fn fields(
        &self,
        table_columns: &dyn Fn(&str) -> Option<Columns>,
    ) -> Option<Vec<Field>> {
        let f = |name: &str, oid: u32, size: i16| field(name, oid, size);
        Some(match self {
            Kind::Const(_) | Kind::Echo | Kind::DivZero => vec![f("?column?", INT4, 4)],
            Kind::Series(..) => vec![f("generate_series", INT4, 4)],
            Kind::Repeat => vec![f("repeat", TEXT, -1)],
            Kind::Unlock => vec![f("pg_advisory_unlock", BOOL, 1)],
            Kind::DivSeries => vec![f("?column?", NUMERIC, -1)],
            Kind::Four => vec![
                f("?column?", INT4, 4),
                f("?column?", TEXT, -1),
                f("numeric", NUMERIC, -1),
                f("interval", INTERVAL, 16),
            ],
            Kind::Insert {
                returning: true, ..
            } => vec![f("id", INT8, 8)],
            Kind::SelectFrom(table, col) => {
                let cols = table_columns(table)?;
                cols.iter()
                    .enumerate()
                    .filter(|(_, (n, _))| col.as_deref().is_none_or(|c| c == n))
                    .map(|(i, (n, oid))| Field {
                        table_oid: 16_384,
                        column: i as i16 + 1,
                        ..f(n, *oid, if *oid == INT8 { 8 } else { 4 })
                    })
                    .collect()
            }
            Kind::Fetch(_) => vec![f("?column?", INT4, 4)],
            Kind::Sleep => vec![f("pg_sleep", VOID, 4)],
            Kind::Activity(_) => vec![f("count", INT8, 8)],
            _ => return None,
        })
    }
}

fn unknown(sql: &str) -> PgError {
    PgError::error(
        *b"42601",
        format!("the libpq_pipeline engine does not know {sql:?}"),
    )
}

fn arg(s: &str) -> Option<Arg> {
    let s = s.trim();
    match s.strip_prefix('$') {
        Some(n) => n.parse::<usize>().ok().map(|n| Arg::Param(n - 1)),
        None => s.parse().ok().map(Arg::Lit),
    }
}

fn between<'a>(s: &'a str, open: &str, close: char) -> Option<&'a str> {
    let at = s.find(open)? + open.len();
    let end = s[at..].rfind(close)? + at;
    Some(&s[at..end])
}

/// One statement's kind; the errors `Parse` raises for what Postgres's
/// parser and analyser refuse.
pub(super) fn classify(sql: &str) -> Result<Kind, PgError> {
    let s = sql.trim().trim_end_matches(';').trim_end();
    let lower = s.to_ascii_lowercase();
    Ok(match lower.as_str() {
        "begin" | "begin transaction" => Kind::Begin,
        "commit" => Kind::Commit,
        "rollback" => Kind::Rollback,
        "select 0/0" => Kind::DivZero,
        "select $1" => Kind::Echo,
        "select repeat('xyzxz', 12)" => Kind::Repeat,
        "select pg_catalog.pg_advisory_unlock(1,1)" => Kind::Unlock,
        "select 1.0/g from generate_series(3, -1, -1) g" => Kind::DivSeries,
        "select $1, '42', $1::numeric, interval '1 sec'" => Kind::Four,
        "select pg_sleep($1)" => Kind::Sleep,
        "select count(*) from pg_stat_activity where pid = $1 and state = $2" => {
            Kind::Activity(false)
        }
        "select count(*) from pg_stat_activity where pid = $1 and wait_event = $2" => {
            Kind::Activity(true)
        }
        "select no_such_function($1)" => {
            let mut e = PgError::error(
                *b"42883",
                "function no_such_function(integer) does not exist",
            )
            .at(8);
            e.hint = Some(
                "No function matches the given name and argument types. You might need to add explicit type casts."
                    .into(),
            );
            return Err(e);
        }
        _ if lower.starts_with("set ") => Kind::Set,
        _ if lower.starts_with("select generate_series(") => {
            let inner = between(s, "generate_series(", ')').ok_or_else(|| unknown(sql))?;
            let (a, b) = inner.split_once(',').ok_or_else(|| unknown(sql))?;
            match (arg(a), arg(b)) {
                (Some(Arg::Lit(a)), Some(b)) => Kind::Series(a, b),
                _ => return Err(unknown(sql)),
            }
        }
        _ if lower.starts_with("select ") && lower[7..].parse::<i32>().is_ok() => {
            Kind::Const(lower[7..].parse().unwrap_or(0))
        }
        _ if lower.starts_with("drop table if exists ") => {
            Kind::DropIfExists(lower["drop table if exists ".len()..].trim().into())
        }
        _ if lower.starts_with("create ") && lower.contains(" table ") => {
            let rest = &lower[lower.find(" table ").map_or(0, |i| i + 7)..];
            let (table, cols) = rest.split_once('(').ok_or_else(|| unknown(sql))?;
            let cols = cols.trim_end_matches(')');
            let mut columns = Vec::new();
            let mut unique = false;
            for c in cols.split(',') {
                let mut words = c.split_whitespace();
                let (Some(name), Some(ty)) = (words.next(), words.next()) else {
                    return Err(unknown(sql));
                };
                let oid = match ty {
                    "bigint" | "int8" => INT8,
                    "integer" | "int" | "int4" | "serial" => INT4,
                    _ => return Err(unknown(sql)),
                };
                unique |= c.contains("primary key") && ty != "serial";
                columns.push((name.to_owned(), oid));
            }
            Kind::Create {
                table: table.trim().into(),
                columns,
                unique,
            }
        }
        _ if lower.starts_with("insert into ") => {
            let rest = &lower["insert into ".len()..];
            let (head, values) = rest.split_once(" values ").ok_or_else(|| unknown(sql))?;
            let (table, columns) = match head.split_once('(') {
                Some((t, c)) => (
                    t.trim(),
                    c.trim_end_matches(')')
                        .split(',')
                        .map(|c| c.trim().to_owned())
                        .collect(),
                ),
                None => (head.trim(), Vec::new()),
            };
            let returning = values.contains(" returning ");
            let list = between(values, "(", ')').ok_or_else(|| unknown(sql))?;
            let values = list
                .split(',')
                .map(arg)
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| unknown(sql))?;
            Kind::Insert {
                table: table.into(),
                columns,
                values,
                returning,
            }
        }
        _ if lower.starts_with("select ") && lower.contains(" from ") => {
            let (col, table) = lower[7..]
                .split_once(" from ")
                .ok_or_else(|| unknown(sql))?;
            let col = (col.trim() != "*").then(|| col.trim().to_owned());
            Kind::SelectFrom(table.trim().into(), col)
        }
        _ if lower.starts_with("declare ") && lower.ends_with(" cursor for select 1") => {
            Kind::Declare(lower.split_whitespace().nth(1).unwrap_or_default().into())
        }
        _ if lower.starts_with("fetch 1 from ") => Kind::Fetch(lower[13..].trim().into()),
        _ if lower.starts_with("close ") => Kind::CloseCursor(lower[6..].trim().into()),
        _ => return Err(unknown(sql)),
    })
}

/// The statements of a simple query; `Parse` refuses more than one.
pub(super) fn split(sql: &str) -> Vec<&str> {
    sql.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// `Parse` of more than one statement.
pub(super) fn multiple() -> PgError {
    PgError::error(
        *b"42601",
        "cannot insert multiple commands into a prepared statement",
    )
}

/// `22012`.
pub(super) fn division_by_zero() -> PgError {
    PgError::error(*b"22012", "division by zero")
}

/// The warning `pg_advisory_unlock` gives for a lock not held.
pub(super) fn not_owned() -> PgError {
    PgError::new(
        Severity::Warning,
        *b"01000",
        "you don't own a lock of type ExclusiveLock",
    )
}

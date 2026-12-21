//! The statements the test engine knows, each answered as Postgres 17
//! answers it, and the one misspelling the conversations use.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use crate::engine::Field;
use crate::error::PgError;
use crate::rows::{Column, Values};

/// What a known statement does.
#[derive(Debug)]
pub enum Spec {
    /// Returns these rows.
    Rows {
        /// The columns.
        fields: Vec<Field>,
        /// The values, `rows` long each.
        columns: &'static [Column<'static>],
        /// Rows.
        rows: usize,
    },
    /// `SELECT $1::int4 AS v`.
    Echo,
    /// Fails when run.
    Fail(PgError),
    /// `BEGIN`.
    Begin,
    /// `COMMIT`.
    Commit,
    /// `ROLLBACK`.
    Rollback,
    /// `SELECT pg_sleep(n)`: waits, or ends with `57014` when cancelled.
    Sleep(u64),
    /// An empty statement.
    Empty,
}

pub(super) fn field(name: &str, type_oid: u32, type_size: i16) -> Field {
    Field {
        name: name.into(),
        table_oid: 0,
        column: 0,
        type_oid,
        type_size,
        type_modifier: -1,
    }
}

fn leak<T>(v: Vec<T>) -> &'static [T] {
    Vec::leak(v)
}

fn text(values: &[&str]) -> Values<'static> {
    let mut offsets = vec![0u32];
    let mut data = Vec::new();
    for v in values {
        data.extend_from_slice(v.as_bytes());
        offsets.push(data.len() as u32);
    }
    Values::Text {
        offsets: leak(offsets),
        data: leak(data),
    }
}

fn col(values: Values<'static>) -> Column<'static> {
    Column {
        values,
        validity: None,
    }
}

fn null(values: Values<'static>) -> Column<'static> {
    Column {
        values,
        validity: Some(leak(vec![0u8])),
    }
}

fn rows(fields: Vec<Field>, columns: Vec<Column<'static>>, rows: usize) -> Spec {
    Spec::Rows {
        fields,
        columns: leak(columns),
        rows,
    }
}

fn int4(name: &str, values: Vec<i32>) -> Spec {
    let n = values.len();
    rows(
        vec![field(name, 23, 4)],
        vec![col(Values::Int32(leak(values)))],
        n,
    )
}

/// The statements the test engine knows, by their exact text.
pub static STATEMENTS: LazyLock<BTreeMap<&'static str, Spec>> = LazyLock::new(|| {
    let mut m = BTreeMap::new();
    m.insert("SELECT 1", int4("?column?", vec![1]));
    m.insert("SELECT 2", int4("?column?", vec![2]));
    m.insert("SELECT generate_series(1,3) AS n", int4("n", vec![1, 2, 3]));
    m.insert(
        "SELECT generate_series(1,5) AS n",
        int4("n", vec![1, 2, 3, 4, 5]),
    );
    m.insert("SELECT generate_series(1,2) AS n", int4("n", vec![1, 2]));
    m.insert(
        "SELECT 1 AS a, 'x'::text AS b, NULL::int8 AS c, true AS d",
        rows(
            vec![
                field("a", 23, 4),
                field("b", 25, -1),
                field("c", 20, 8),
                field("d", 16, 1),
            ],
            vec![
                col(Values::Int32(leak(vec![1]))),
                col(text(&["x"])),
                null(Values::Int64(leak(vec![0]))),
                col(Values::Bool(leak(vec![1]))),
            ],
            1,
        ),
    );
    m.insert(
        "SELECT 32767::int2 AS a, (-2147483648)::int4 AS b, 9223372036854775807::int8 AS c, false AS d, 'h\u{e9}llo'::text AS e, '\\x00ff'::bytea AS f, 1.5e300::float8 AS g, NULL::text AS h",
        rows(
            edge_fields(),
            vec![
                col(Values::Int16(leak(vec![32767]))),
                col(Values::Int32(leak(vec![i32::MIN]))),
                col(Values::Int64(leak(vec![i64::MAX]))),
                col(Values::Bool(leak(vec![0]))),
                col(text(&["h\u{e9}llo"])),
                col(Values::Bytea { offsets: leak(vec![0, 2]), data: leak(vec![0x00, 0xff]) }),
                col(Values::Float64(leak(vec![1.5e300]))),
                null(text(&[""])),
            ],
            1,
        ),
    );
    m.insert(
        "SELECT (-32768)::int2 AS a, 2147483647::int4 AS b, (-9223372036854775808)::int8 AS c, true AS d, ''::text AS e, ''::bytea AS f, '-0'::float8 AS g, 'NaN'::float8 AS h",
        rows(
            edge_fields_2(),
            vec![
                col(Values::Int16(leak(vec![i16::MIN]))),
                col(Values::Int32(leak(vec![i32::MAX]))),
                col(Values::Int64(leak(vec![i64::MIN]))),
                col(Values::Bool(leak(vec![1]))),
                col(text(&[""])),
                col(Values::Bytea { offsets: leak(vec![0, 0]), data: leak(vec![]) }),
                col(Values::Float64(leak(vec![-0.0]))),
                col(Values::Float64(leak(vec![f64::NAN]))),
            ],
            1,
        ),
    );
    m.insert("SELECT $1::int4 AS v", Spec::Echo);
    m.insert(
        "SELECT 1/0",
        Spec::Fail(PgError::error(*b"22012", "division by zero")),
    );
    m.insert("BEGIN", Spec::Begin);
    m.insert("COMMIT", Spec::Commit);
    m.insert("ROLLBACK", Spec::Rollback);
    m.insert("SELECT pg_sleep(5)", Spec::Sleep(5));
    m.insert("SELECT pg_sleep(1)", Spec::Sleep(1));
    m.insert("SELECT pg_sleep(0)", Spec::Sleep(0));
    m.insert("", Spec::Empty);
    m
});

fn edge_fields() -> Vec<Field> {
    vec![
        field("a", 21, 2),
        field("b", 23, 4),
        field("c", 20, 8),
        field("d", 16, 1),
        field("e", 25, -1),
        field("f", 17, -1),
        field("g", 701, 8),
        field("h", 25, -1),
    ]
}

fn edge_fields_2() -> Vec<Field> {
    let mut f = edge_fields();
    f[7] = field("h", 701, 8);
    f
}

pub(super) fn sleep_fields() -> Vec<Field> {
    vec![field("pg_sleep", 2278, 4)]
}

/// Looks a statement up, or fails as Postgres's parser would for the one
/// misspelling the conversations use.
pub(super) fn lookup(sql: &str, whole: &str) -> Result<&'static Spec, PgError> {
    if let Some(s) = STATEMENTS.get(sql) {
        return Ok(s);
    }
    if let Some(rest) = sql.strip_prefix("SELEC")
        && (rest.is_empty() || rest.starts_with(' '))
    {
        let at = whole.find(sql).unwrap_or(0) as u32 + 1;
        return Err(PgError::error(*b"42601", "syntax error at or near \"SELEC\"").at(at));
    }
    Err(PgError::error(
        *b"XX000",
        format!("testkit has no answer for \"{sql}\""),
    ))
}

pub(super) fn is_exit(spec: &Spec) -> bool {
    matches!(spec, Spec::Commit | Spec::Rollback)
}

pub(super) fn aborted() -> PgError {
    PgError::error(
        *b"25P02",
        "current transaction is aborted, commands ignored until end of transaction block",
    )
}

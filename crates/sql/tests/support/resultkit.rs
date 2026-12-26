//! Shared by the result-corpus tests: the reference tables loaded from the corpus's setup,
//! binding, planning and running a statement, and rows as Postgres's text.

use pscale_exec::scalar::ops;
use pscale_exec::types::Datum;
use pscale_sql::plan::PlanSettings;
use pscale_sql::{Bound, MemCatalog, Settings, Statement, bind_sql};
use serde_json::Value;

use super::corpus;
use super::refeval::{self, Failure, Tables};

/// A row as text, Postgres's output form, `None` for null.
pub type TextRow = Vec<Option<String>>;

pub fn text(rows: &[Vec<Datum>]) -> Vec<TextRow> {
    rows.iter()
        .map(|r| {
            r.iter()
                .map(|d| {
                    (!d.is_null()).then(|| {
                        let mut s = String::new();
                        ops::output(d, Default::default(), &mut s);
                        s
                    })
                })
                .collect()
        })
        .collect()
}

pub fn recorded(v: &Value) -> Vec<TextRow> {
    v.as_array()
        .map(|rows| {
            rows.iter()
                .map(|r| {
                    r.as_array()
                        .map(|c| c.iter().map(|x| x.as_str().map(str::to_string)).collect())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn sorted(mut rows: Vec<TextRow>) -> Vec<TextRow> {
    rows.sort();
    rows
}

/// Binds, plans and runs `sql` over `tables`.
pub fn execute(
    catalog: &MemCatalog,
    tables: &mut Tables,
    sql: &str,
    settings: &PlanSettings,
) -> Result<(Bound, Vec<Vec<Datum>>), Failure> {
    let failure = |e: pscale_sql::SqlError| Failure {
        code: e.code.as_str().to_string(),
        message: e.message,
    };
    let bound = bind_sql(catalog, &Settings::default(), sql, &[]).map_err(failure)?;
    let q = pscale_sql::plan::plan_with(&bound, settings).map_err(failure)?;
    validate(&bound, &q, sql);
    let rows = refeval::run(&q, tables, &[])?;
    Ok((bound, rows))
}

/// Every expression of `q` type-checks against its input, and the plan's output types are the
/// statement's described types: a lowering bug fails here, before any row is compared.
pub fn validate(bound: &Bound, q: &pscale_exec::plan::Query, sql: &str) {
    let fields = q
        .schema()
        .unwrap_or_else(|e| panic!("{sql}: plan does not validate: {e:?}"));
    let planned: Vec<(u32, i32)> = fields.iter().map(|f| (f.ty.oid(), f.ty.typmod)).collect();
    let described: Vec<(u32, i32)> = bound
        .columns()
        .iter()
        // The rows of a table are described by the number of its row type.
        .map(|c| (if c.ty.oid >= 16384 { 2249 } else { c.ty.oid }, c.ty.typmod))
        .collect();
    let dml_without_returning = described.is_empty() && table_id(bound).is_some();
    if !dml_without_returning {
        assert_eq!(
            planned, described,
            "{sql}: plan output types differ from describe"
        );
    }
}

/// The table a DML statement writes, for `after=`.
pub fn table_id(b: &Bound) -> Option<u64> {
    match &b.stmt {
        Statement::Insert { table, .. }
        | Statement::Update { table, .. }
        | Statement::Delete { table, .. } => Some(u64::from(table.id)),
        Statement::Select { .. } => None,
    }
}

/// Loads the setup's `INSERT`s.
pub fn load(catalog: &MemCatalog, setup: &str) -> Tables {
    let mut tables = Tables::new();
    let stmts = pscale_sql::parse::parse(setup, true).expect("setup parses");
    for s in stmts {
        let at = usize::try_from(s.stmt_location).unwrap_or(0);
        let len = usize::try_from(s.stmt_len).unwrap_or(0);
        let text = if len == 0 {
            &setup[at..]
        } else {
            &setup[at..at + len]
        };
        if text.trim_start().to_lowercase().starts_with("insert") {
            execute(catalog, &mut tables, text, &PlanSettings::default())
                .unwrap_or_else(|e| panic!("setup {text}: {e:?}"));
        }
    }
    tables
}

/// Statements whose outcome Postgres decides by the plan's shape: an initplan read as an index
/// key runs when the scan starts, one in a filter only when a row reaches it. Recorded with
/// the index Postgres raises; with `enable_indexscan` and `enable_bitmapscan` off it returns
/// no rows (checked against Postgres 17), as a plan without index scans does here.
const PLAN_DEPENDENT: &[&str] = &[
    "select a from t where a < 0 and b = (select z from u)",
    "select a from t where c = 'none' and b = (select z from u)",
];

/// Whether succeeding where Postgres raised is the plan-shape difference above, for a plan
/// made without index scans.
pub fn plan_dependent(sql: &str, index_scans: bool) -> bool {
    !index_scans && PLAN_DEPENDENT.contains(&sql)
}

/// Statements where Postgres folds a join's ON condition on its own and raises, while the
/// planner here pushes it into one conjunction with a WHERE that folds to `false`, which
/// short-circuits it: a known gap of the planner, listed in the sql VERIFIED.md under AC-43.
const FOLDED_TOGETHER: &[&str] = &["select * from t join u on 1/0 = 1 where false"];

/// Whether succeeding where Postgres raised is the folding difference above.
pub fn folded_together(sql: &str) -> bool {
    FOLDED_TOGETHER.contains(&sql)
}

/// Statements where Postgres plans no subquery under a constant-false restriction on it (any
/// subquery it cannot pull up, or a sublink in a conjunction with `false`), while the planner
/// here folds it and raises: a known gap, listed in the sql VERIFIED.md under AC-43.
const FOLDED_UNDER_FALSE: &[&str] = &[
    "select * from (select sum(1/0) from t) x where false",
    "select * from (select a from t where a > 1/0 order by a) x where false",
    "select * from u where false and x = (select a from t where a > 1/0 limit 1)",
];

/// A documented difference where Postgres succeeds: numeric holds 38 digits (the executor's
/// spec), and the folding gap above.
pub fn known_difference(sql: &str, e: &Failure) -> bool {
    (e.code == "22003" && e.message == "value overflows numeric format")
        || (e.code == "22012" && FOLDED_UNDER_FALSE.contains(&sql))
}

/// The result corpus with its setup loaded into reference tables.
pub fn base() -> (corpus::Corpus, Tables) {
    let c = corpus::load("results");
    let text_sql =
        std::fs::read_to_string(corpus::oracle_dir().join("results.sql")).expect("corpus");
    let setup = corpus::sections(&text_sql)
        .into_iter()
        .find(|s| s.mode == "setup")
        .map(|s| s.body)
        .unwrap_or_default();
    let tables = load(&c.catalog, &setup);
    (c, tables)
}

//! The harness's database: tables kept as rows, the session settings the
//! regression files change, and statements run on the executor.

use std::collections::{BTreeMap, BTreeSet};

use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build, collect};
use pscale_exec::plan::TableRef;
use pscale_exec::scalar::datetime::{DateOrder, DateOutput, DateStyle};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, TypeKind};

use super::plan::{self, Stop};
use super::query;
use super::script::Expected;
use super::sql::Stmt;

/// What a statement gave on the executor: its rows (as psql shows each
/// value) with, per column, whether psql right-aligns it.
pub struct Got {
    pub result: Expected,
    pub right_aligned: Vec<bool>,
}

pub struct Db {
    tables: BTreeMap<String, (TableRef, Vec<Vec<Datum>>)>,
    /// Tables a statement the harness does not run may have changed: a
    /// statement reading one is not ported.
    tainted: Vec<String>,
    /// How psql shows a null (`\pset null`).
    pub null: String,
    /// `DateStyle`: pg_regress starts every file at `Postgres, MDY`.
    style: DateStyle,
    /// `bytea_output = escape`: the executor writes hex only.
    bytea_escape: bool,
    /// `extra_float_digits` at or below zero: Postgres rounds float output
    /// to 15 (or fewer) digits; the executor writes the shortest exact form.
    float_rounded: bool,
    /// Tables written inside the open transaction block, if one is open:
    /// a `ROLLBACK` the harness does not run taints them.
    txn: Option<Vec<String>>,
    /// Other settings changed and not reset: the harness does not model
    /// them, so a statement run under one is not ported.
    changed: BTreeSet<String>,
    /// Statements run outside a transaction block: the clock moves one
    /// second for each, as `now` moves between Postgres's transactions,
    /// and stands still inside a block.
    ticks: i64,
    /// The data file the last `\set filename` named, for `COPY`.
    pub filename: Option<String>,
}

/// Settings that change only how Postgres plans and runs a query, never
/// its rows: the planner method switches and costs, parallel query, JIT
/// and memory before spilling (Postgres 17 manual, 19.4 and 19.7). They
/// may change the order of rows a statement leaves unordered; the harness
/// compares only groups as multisets, so any other such change shows as
/// a difference, never hides one.
fn plan_only(name: &str) -> bool {
    name.starts_with("enable_")
        || name.ends_with("_cost")
        || name.contains("parallel")
        || name.starts_with("jit")
        || name == "work_mem"
        || name == "hash_mem_multiplier"
}

/// The word after a statement's first word, `UNIQUE` or `OR REPLACE`
/// kept (`CREATE UNIQUE INDEX` changes what later writes do).
fn words_after<'a>(lower: &'a str, first: &str) -> &'a str {
    let mut w = lower.split_whitespace();
    if w.next() != Some(first) {
        return "";
    }
    w.next().unwrap_or("")
}

impl Db {
    pub fn new() -> Db {
        Db {
            tables: BTreeMap::new(),
            tainted: Vec::new(),
            null: String::new(),
            style: REGRESS_STYLE,
            bytea_escape: false,
            float_rounded: false,
            txn: None,
            changed: BTreeSet::new(),
            ticks: 0,
            filename: None,
        }
    }

    /// Applies `SET` and `RESET`; returns false for any other statement.
    pub fn setting(&mut self, text: &str) -> bool {
        let lower = text.trim().trim_end_matches(';').to_ascii_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        match words.as_slice() {
            ["reset", "all"] => {
                self.changed.clear();
                self.bytea_escape = false;
                self.float_rounded = false;
                self.style = REGRESS_STYLE;
            }
            ["reset", name] => {
                self.bytea_escape &= *name != "bytea_output";
                self.float_rounded &= *name != "extra_float_digits";
                if *name == "datestyle" {
                    self.style = REGRESS_STYLE;
                }
                self.changed.remove(*name);
            }
            ["set", rest @ ..] if !rest.is_empty() && rest[0] != "transaction" => {
                let rest: Vec<&str> = rest
                    .iter()
                    .copied()
                    .skip_while(|w| *w == "session" || *w == "local")
                    .collect();
                let Some(name) = rest.first() else {
                    return false;
                };
                let name = name.split('=').next().unwrap_or(name);
                let value = lower.split_once(name).map_or("", |x| x.1);
                if name == "datestyle" {
                    self.style = datestyle(self.style, value);
                } else if name == "bytea_output" {
                    self.bytea_escape = !is_default(name, value);
                } else if name == "extra_float_digits" {
                    let n = value
                        .trim()
                        .trim_start_matches("to")
                        .trim_start_matches('=');
                    // Any value above zero gives the shortest exact output.
                    self.float_rounded = n.trim().parse::<i32>().map_or(true, |n| n <= 0);
                } else if name == "escape_string_warning" {
                    // Only adds WARNING lines, which are not compared.
                } else if plan_only(name) {
                    // Chooses among plans that return the same rows.
                } else if is_default(name, value) {
                    // Setting a server default back is no change.
                    self.changed.remove(name);
                } else {
                    self.changed.insert(name.to_string());
                }
            }
            _ => return false,
        }
        true
    }

    /// Why the session keeps this statement from being compared, if it
    /// does: a setting the harness does not model.
    pub fn session_differs(&self) -> Option<String> {
        self.changed
            .iter()
            .next()
            .map(|name| format!("runs under SET {name}"))
    }

    /// What expressions read besides their rows: the session's DateStyle
    /// and a clock for `now`, `today` and the like, which the regression
    /// files only compare with each other: 2026-12-21 12:34:56.789 local,
    /// one second later for each statement run outside a transaction
    /// block (a file stays far from midnight).
    pub fn env(&self) -> Env<'static> {
        Env {
            date_style: self.style,
            now: Some(9_851 * 86_400_000_000 + 45_296_789_000 + self.ticks * 1_000_000),
            ..Env::default()
        }
    }

    /// Notes a statement that was not run: the tables it names may now
    /// differ from Postgres's, unless it only reads.
    pub fn skipped(&mut self, text: &str) {
        let lower = text.to_ascii_lowercase();
        let first = lower.split_whitespace().next().unwrap_or("");
        if matches!(first, "rollback" | "abort") {
            // Undoes writes the harness kept.
            if let Some(written) = self.txn.take() {
                self.tainted.extend(written);
            }
            return;
        }
        // Reading, planning and statistics leave every table's rows as
        // they were; so do a table's storage parameters. `EXPLAIN ANALYZE`
        // runs its statement.
        let explain_only = first == "explain" && !lower.contains("analyze");
        if matches!(first, "select" | "analyze" | "vacuum")
            || explain_only
            || (first == "alter" && lower.contains(" set (") && !lower.contains(" column "))
        {
            return;
        }
        let words: Vec<&str> = lower
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .collect();
        // A new table, plain index, view, function, type or aggregate
        // changes no other table's rows, nor what later writes to one do,
        // unless the table inherits from one or is its partition.
        let second = words_after(&lower, "create");
        let creates = matches!(
            second,
            "table" | "temp" | "temporary" | "index" | "view" | "function" | "type" | "aggregate"
        ) && !lower.contains("inherits")
            && !lower.contains("partition");
        for (i, w) in words.iter().enumerate() {
            if creates && !(i > 0 && words[i - 1] == "table") {
                continue;
            }
            // A table this statement makes, or one it may change.
            let made = i > 0 && words[i - 1] == "table";
            if made || self.tables.contains_key(*w) {
                self.tainted.push((*w).to_string());
            }
        }
    }

    /// Whether the statement reads a table that may differ.
    pub fn reads_tainted(&self, text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        lower
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|w| self.tainted.iter().any(|t| t == w))
    }

    pub fn run(&mut self, stmt: &Stmt) -> Result<Got, Stop> {
        if self.txn.is_none() {
            self.ticks += 1;
        }
        let env = self.env();
        let nothing = Got {
            result: Expected::Nothing,
            right_aligned: vec![],
        };
        match stmt {
            Stmt::Create(name, cols) => {
                let columns = cols
                    .iter()
                    .map(|(c, t)| Ok(Field::new(c.clone(), plan::sql_type(t)?, true)))
                    .collect::<Result<Vec<_>, Stop>>()?;
                self.tainted.retain(|t| t != name);
                let id = self.tables.len() as u64 + 1;
                let t = TableRef {
                    id,
                    name: name.clone(),
                    columns,
                    primary_key: vec![],
                };
                self.tables.insert(name.clone(), (t, Vec::new()));
                Ok(nothing)
            }
            Stmt::Insert(name, cols, rows) => {
                let Some((t, stored)) = self.tables.get_mut(name) else {
                    return Err(Stop::Unsupported(format!("table {name}")));
                };
                let cols: Vec<usize> = match cols {
                    None => (0..t.columns.len()).collect(),
                    Some(c) => c
                        .iter()
                        .map(|n| {
                            t.columns
                                .iter()
                                .position(|f| &f.name == n)
                                .ok_or_else(|| Stop::Unsupported(n.clone()))
                        })
                        .collect::<Result<_, _>>()?,
                };
                let mut new = Vec::new();
                for r in rows {
                    new.push(query::insert_row(
                        t,
                        &cols[..r.len().min(cols.len())],
                        r,
                        env,
                    )?);
                }
                stored.extend(new);
                if let Some(w) = &mut self.txn {
                    w.push(name.clone());
                }
                Ok(nothing)
            }
            Stmt::Begin => {
                self.txn = Some(Vec::new());
                Ok(nothing)
            }
            Stmt::Commit => {
                self.txn = None;
                Ok(nothing)
            }
            Stmt::DeleteAll(name) => {
                let Some((_, stored)) = self.tables.get_mut(name) else {
                    return Err(Stop::Unsupported(format!("table {name}")));
                };
                stored.clear();
                match &mut self.txn {
                    Some(w) => w.push(name.clone()),
                    None => self.tainted.retain(|t| t != name),
                }
                Ok(nothing)
            }
            Stmt::Select(s) => {
                let table = match &s.from {
                    None => None,
                    Some((n, _)) => Some(
                        self.tables
                            .get(n)
                            .ok_or_else(|| Stop::Unsupported(format!("table {n}")))?,
                    ),
                };
                let plan = query::select(s, table.map(|t| &t.0), env)?;
                let schema = plan.schema()?;
                if self.bytea_escape && schema.iter().any(|f| f.ty.kind == TypeKind::Bytea) {
                    return Err(Stop::Unsupported("bytea_output escape".into()));
                }
                if self.float_rounded
                    && schema
                        .iter()
                        .any(|f| matches!(f.ty.kind, TypeKind::Float4 | TypeKind::Float8))
                {
                    return Err(Stop::Unsupported("extra_float_digits <= 0 output".into()));
                }
                let mut src = MemSource::new();
                if let Some((t, rows)) = table {
                    src.insert(t, rows)?;
                }
                let budget = MemoryBudget::new(64 << 20);
                let cx = Context {
                    env,
                    source: &src,
                    interrupt: None,
                };
                let mut op = build(&plan, &budget).map_err(Stop::from)?;
                let rows = collect(op.as_mut(), &cx)?;
                let show = |d: &Datum| {
                    let mut s = String::new();
                    if d.is_null() {
                        s.push_str(&self.null);
                    } else {
                        ops::output(d, self.style, &mut s);
                    }
                    s
                };
                Ok(Got {
                    result: Expected::Rows(
                        rows.iter().map(|r| r.iter().map(show).collect()).collect(),
                    ),
                    right_aligned: schema.iter().map(|f| f.ty.kind.is_numeric()).collect(),
                })
            }
        }
    }
}

/// Whether `value` (the text after the setting's name) is the Postgres 17
/// default of setting `name`, for the settings the regression files set
/// to their default.
fn is_default(name: &str, value: &str) -> bool {
    let value = value
        .trim()
        .trim_start_matches("to")
        .trim_start_matches('=')
        .trim()
        .trim_matches('\'')
        .trim();
    let on = matches!(value, "on" | "true" | "yes" | "1");
    match name {
        "standard_conforming_strings" => on,
        "bytea_output" => value == "hex",
        _ => false,
    }
}

/// pg_regress's `PGDATESTYLE`: `Postgres, MDY`.
const REGRESS_STYLE: DateStyle = DateStyle {
    output: DateOutput::Postgres,
    order: DateOrder::Mdy,
};

/// `check_datestyle`: the words of a `SET datestyle` value applied to
/// `old`; `German` also sets `DMY` unless the value names an order.
fn datestyle(old: DateStyle, value: &str) -> DateStyle {
    let mut new = old;
    let mut have_order = false;
    for v in value
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|v| !v.is_empty() && *v != "to")
    {
        match v {
            "iso" => new.output = DateOutput::Iso,
            "sql" => new.output = DateOutput::Sql,
            "postgres" => new.output = DateOutput::Postgres,
            "german" => {
                new.output = DateOutput::German;
                if !have_order {
                    new.order = DateOrder::Dmy;
                }
            }
            "ymd" => (new.order, have_order) = (DateOrder::Ymd, true),
            "dmy" | "euro" | "european" => (new.order, have_order) = (DateOrder::Dmy, true),
            "mdy" | "us" | "noneuro" | "noneuropean" => {
                (new.order, have_order) = (DateOrder::Mdy, true);
            }
            "default" => new = REGRESS_STYLE,
            _ => {}
        }
    }
    new
}

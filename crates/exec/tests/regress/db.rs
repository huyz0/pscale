//! The harness's database: tables kept as rows, the session settings the
//! regression files change, and statements run on the executor.

use std::collections::{BTreeMap, BTreeSet};

use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build, collect};
use pscale_exec::plan::TableRef;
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
    /// `DateStyle`'s output style and field order. pg_regress starts
    /// every file at `Postgres, MDY`; the executor writes ISO only.
    style: String,
    order: String,
    /// `bytea_output = escape`: the executor writes hex only.
    bytea_escape: bool,
    /// `extra_float_digits` at or below zero: Postgres rounds float output
    /// to 15 (or fewer) digits; the executor writes the shortest exact form.
    float_rounded: bool,
    /// Other settings changed and not reset: the harness does not model
    /// them, so a statement run under one is not ported.
    changed: BTreeSet<String>,
}

impl Db {
    pub fn new() -> Db {
        Db {
            tables: BTreeMap::new(),
            tainted: Vec::new(),
            null: String::new(),
            style: "postgres".into(),
            order: "mdy".into(),
            bytea_escape: false,
            float_rounded: false,
            changed: BTreeSet::new(),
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
                self.style = "postgres".into();
                self.order = "mdy".into();
            }
            ["reset", name] => {
                self.bytea_escape &= *name != "bytea_output";
                self.float_rounded &= *name != "extra_float_digits";
                if *name == "datestyle" {
                    self.style = "postgres".into();
                    self.order = "mdy".into();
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
                    for v in value
                        .split(|c: char| !c.is_ascii_alphabetic())
                        .filter(|v| !v.is_empty())
                    {
                        match v {
                            "iso" | "postgres" | "sql" | "german" => self.style = v.into(),
                            "mdy" | "us" | "noneuropean" | "noneuro" => self.order = "mdy".into(),
                            "dmy" | "euro" | "european" => self.order = "dmy".into(),
                            "ymd" => self.order = "ymd".into(),
                            _ => {}
                        }
                    }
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
    /// does: a setting the harness does not model, or a date input order
    /// the executor does not read.
    pub fn session_differs(&self, text: &str) -> Option<String> {
        if let Some(name) = self.changed.iter().next() {
            return Some(format!("runs under SET {name}"));
        }
        let lower = text.to_ascii_lowercase();
        if self.order != "mdy" && (lower.contains("date") || lower.contains("timestamp")) {
            return Some(format!("DateStyle {} input, FR-T6", self.order));
        }
        None
    }

    /// Notes a statement that was not run: the tables it names may now
    /// differ from Postgres's, unless it only reads.
    pub fn skipped(&mut self, text: &str) {
        let lower = text.to_ascii_lowercase();
        if lower.trim_start().starts_with("select") {
            return;
        }
        let words: Vec<&str> = lower
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .collect();
        for (i, w) in words.iter().enumerate() {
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
                    new.push(query::insert_row(t, &cols[..r.len().min(cols.len())], r)?);
                }
                stored.extend(new);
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
                let plan = query::select(s, table.map(|t| &t.0))?;
                let schema = plan.schema()?;
                if self.style != "iso"
                    && schema
                        .iter()
                        .any(|f| matches!(f.ty.kind, TypeKind::Date | TypeKind::Timestamp))
                {
                    return Err(Stop::Unsupported(format!(
                        "DateStyle {} output, FR-T6",
                        self.style
                    )));
                }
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
                    env: Env::default(),
                    source: &src,
                };
                let mut op = build(&plan, &budget).map_err(Stop::from)?;
                let rows = collect(op.as_mut(), &cx)?;
                let show = |d: &Datum| {
                    let mut s = String::new();
                    if d.is_null() {
                        s.push_str(&self.null);
                    } else {
                        ops::output(d, &mut s);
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

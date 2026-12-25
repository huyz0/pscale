//! `EXPLAIN`: the plan that runs, as Postgres prints plans (`explain.c`).
//!
//! The nodes are the executor's under the names of Postgres's that do the same, so that people and
//! tools can read them. [`Shown::new`] plans a statement, keeping what a plan has no use for, such as
//! the names that the statement gives its tables; [`Shown::lines`] prints it, with what
//! [`Watch`] saw if it ran.

mod before;
mod conflict;
mod cost;
mod expr;
mod node;
mod outs;
mod ranked;
mod reads;
mod subplan;
mod tree;
mod window;
mod words;
mod write;

use std::sync::Arc;

use pscale_exec::ops::Watch;
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;

use crate::bind::names::Names;
use crate::bind::{Settings, bind_named};
use crate::catalog::Catalog;
use crate::error::{SqlError, SqlResult};
use crate::ir::Expr;
use crate::plan::generic::for_each_expr;
use crate::plan::program::Program;
use crate::plan::{PlanSettings, plan_named, tables};
use crate::types::SqlType;
use cost::Tables;

/// How it is printed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// Lines for people.
    #[default]
    Text,
    /// One XML document.
    Xml,
    /// One JSON document.
    Json,
    /// One YAML document.
    Yaml,
}

/// What it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// It runs the statement, and says what each node did.
    pub analyze: bool,
    /// Every node's columns, and full names.
    pub verbose: bool,
    /// What the plan is estimated to cost.
    pub costs: bool,
    /// Which settings of the planner are not the defaults.
    pub settings: bool,
    /// The plan of a statement whose parameters are not given.
    pub generic: bool,
    /// Each node's time.
    pub timing: bool,
    /// The time that it took to plan, and to run.
    pub summary: bool,
    /// How it is printed.
    pub format: Format,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            analyze: false,
            verbose: false,
            costs: true,
            settings: false,
            generic: false,
            timing: false,
            summary: false,
            format: Format::Text,
        }
    }
}

/// What the run of a plan adds to what is shown.
#[derive(Default)]
pub struct Ran<'a> {
    /// What each node did, if it ran.
    pub watch: Option<&'a Watch>,
    /// The values of its parameters, if they are to be shown.
    pub params: Arc<[Datum]>,
    /// The rows that a write returned.
    pub returned: u64,
    /// The time that it took to plan, in nanoseconds.
    pub planning: u64,
    /// That it took to run.
    pub running: u64,
    /// The planner's settings that are not the defaults, and their values.
    pub settings: Vec<(String, String)>,
}

/// A planned statement that can be shown.
pub struct Shown {
    /// What to run.
    pub program: Program,
    /// The types of its parameters.
    pub params: Vec<SqlType>,
    names: Names,
    tables: Tables,
}

impl Shown {
    /// Plans `sql`, one statement. `params` are the types of its parameters, as in a protocol `Parse`
    /// message; none, and it can have no parameter.
    pub fn new(
        catalog: &dyn Catalog,
        settings: &Settings,
        plan_settings: &PlanSettings,
        sql: &str,
        params: Option<&[SqlType]>,
    ) -> SqlResult<Shown> {
        let parsed = crate::parse::parse(sql, settings.standard_conforming_strings)?;
        let [raw] = &parsed[..] else {
            return Err(SqlError::internal("an EXPLAIN of no statement"));
        };
        let (mut bound, names) = bind_named(catalog, settings, sql, raw, params)?;
        bound.measure(catalog);
        let mut read = Vec::new();
        let sources = bound.stmt.sources().into_iter().flatten();
        sources.for_each(|r| tables(r, &mut read));
        // Those of what it computes beside its rows.
        for_each_expr(&mut bound.stmt, &mut |e| {
            e.visit(&mut |e| {
                if let Expr::Subquery { rel, .. } = e {
                    tables(rel, &mut read);
                }
            });
        });
        read.extend(bound.stmt.table().cloned());
        let all = read.into_iter().map(|t| {
            let rows = catalog.rows(&t);
            (u64::from(t.id), (t, rows))
        });
        let tables = all.collect();
        let by = (&bound.sizes, plan_settings);
        let (query, views) = plan_named(bound.stmt, bound.next_col, by, Some(&names))?;
        let query = Arc::new(pscale_exec::ops::Ready::new(query));
        Ok(Shown {
            program: Program::new(&query, &views)?,
            params: bound.params,
            names,
            tables,
        })
    }

    /// The rows of `QUERY PLAN`: a line each, or a document in one.
    pub fn lines(&self, options: &Options, style: &Style, ran: &Ran<'_>) -> SqlResult<Vec<String>> {
        let tree = tree::Tree {
            shown: self,
            options,
            style,
            ran,
        };
        let root = tree.root()?;
        Ok(write::write(&root, options, ran))
    }
}

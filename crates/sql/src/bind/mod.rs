//! Binding: Postgres's parse analysis (`analyze.c` and the `parse_*.c` files it calls) for the
//! supported subset. Names resolve through the [`Catalog`], types and operators through
//! `resolve`; the output is a [`Bound`] statement whose describe answers what
//! Postgres's `RowDescription` and `ParameterDescription` would.

mod agg;
mod array;
mod assign;
mod call;
mod check;
pub(crate) use check::bind_check;
mod clause;
mod coerce;
mod common;
pub use common::location;
mod dml;
mod expr;
mod from;
mod grouping;
mod lateral;
mod missing;
mod named_cast;
mod names;
mod notation;
mod ops;
mod scope;
mod select;
mod setops;
mod sets;
mod sets_columns;
mod sublink;
mod target;
mod update;
mod values;
mod with;
mod within;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{Node, RawStmt};

use crate::catalog::{Catalog, ColumnDef, TableDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Rel};
use crate::plan::Sizes;
use crate::types::{SqlType, UNKNOWN, type_name};
pub(crate) use clause::Clause;
pub(crate) use from::keep_only;
pub use names::Names;
pub(crate) use scope::{Item, Scope, ScopeCol};
pub(crate) use sets::one_row;
use std::sync::Arc;

/// Session settings that change how a statement binds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// `search_path`, schemas in order.
    pub search_path: Vec<String>,
    /// `standard_conforming_strings`.
    pub standard_conforming_strings: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            search_path: vec!["public".to_string()],
            standard_conforming_strings: true,
        }
    }
}

/// One result column as a row description reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputColumn {
    /// The name.
    pub name: String,
    /// The type and modifier.
    pub ty: SqlType,
    /// The column's id in the statement's relation.
    pub id: ColId,
}

/// A bound statement.
#[derive(Clone, Debug, PartialEq)]
pub enum Statement {
    /// A query: its relation and the visible columns, in order.
    Select {
        /// The plan.
        rel: Rel,
        /// The result columns.
        output: Vec<OutputColumn>,
    },
    /// `INSERT`.
    Insert {
        /// The table.
        table: Arc<TableDef>,
        /// One row per insert, a value for every column of the table in order.
        source: Rel,
        /// `RETURNING`: over `row`, the inserted row's columns.
        returning: Vec<(OutputColumn, Expr)>,
        /// The ids standing for the inserted row's columns in `returning`.
        row: Vec<ColId>,
        /// Which `CHECK` of the table the row is the first to break, over `row`; null if none.
        check: Option<Expr>,
    },
    /// `UPDATE`.
    Update {
        /// The table.
        table: Arc<TableDef>,
        /// The rows to change: a scan of the table, filtered.
        source: Rel,
        /// The table's column ids in `source`.
        cols: Vec<ColId>,
        /// `(column ordinal, new value over source's columns)`.
        assignments: Vec<(usize, Expr)>,
        /// `RETURNING`: over `row`, the updated row's columns.
        returning: Vec<(OutputColumn, Expr)>,
        /// The ids standing for the updated row's columns in `returning`.
        row: Vec<ColId>,
        /// As for an `INSERT`.
        check: Option<Expr>,
    },
    /// `DELETE`.
    Delete {
        /// The table.
        table: Arc<TableDef>,
        /// The rows to delete.
        source: Rel,
        /// The table's column ids in `source`.
        cols: Vec<ColId>,
        /// `RETURNING`: over `cols`.
        returning: Vec<(OutputColumn, Expr)>,
    },
}

/// A statement bound, with what describe reports.
#[derive(Clone, Debug, PartialEq)]
pub struct Bound {
    /// The statement.
    pub stmt: Statement,
    /// The type of each `$n`, from 1.
    pub params: Vec<SqlType>,
    /// The next unused column id.
    pub next_col: ColId,
    /// The rows of the tables it joins, once they were asked for.
    pub(crate) sizes: Sizes,
}

impl Bound {
    /// The result columns (empty for DML without `RETURNING`).
    pub fn columns(&self) -> Vec<&OutputColumn> {
        match &self.stmt {
            Statement::Select { output, .. } => output.iter().collect(),
            Statement::Insert { returning, .. }
            | Statement::Update { returning, .. }
            | Statement::Delete { returning, .. } => returning.iter().map(|(c, _)| c).collect(),
        }
    }
}

/// The binder's state for one statement.
pub(crate) struct Binder<'a> {
    pub catalog: &'a dyn Catalog,
    pub settings: &'a Settings,
    pub sql: &'a str,
    next_col: ColId,
    /// Each `$n`'s type, once known.
    pub params: Vec<Option<SqlType>>,
    /// Whether `$n` is an error, as in a simple query.
    no_params: bool,
    /// Where each `$n` was first met before it had a type.
    untyped_at: std::collections::BTreeMap<u32, i32>,
    /// Those used where nothing gives them one, in that order.
    untyped: Vec<u32>,
    /// The columns of the rows to insert that are literals or parameters of no type yet.
    bare: Vec<(usize, crate::ir::Expr)>,
    /// Where each output column of the query bound last was written, -1 where that is not known.
    written: Vec<i32>,
    /// Query levels, innermost last.
    pub scopes: Vec<Scope>,
    /// The clause being bound, for the aggregate rules.
    pub clause: Clause,
    /// Names for messages: `(relation, column)` per column id.
    pub names: Names,
    /// Nesting depth of expressions, against the stack.
    pub depth: u32,
    /// How many queries of `WITH`s may come to stand within one another in the query being bound.
    with_level: u32,
    /// The number that the last query of a `WITH` got.
    next_with: u32,
    /// A refusal held until the statement is fully analysed, so that an error Postgres raises
    /// for the same statement wins over the `0A000`.
    pub pending: Option<SqlError>,
    /// Where each window function call bound so far starts, in the order they finished, so
    /// an expression can tell whether it holds one and where (`locate_windowfunc`).
    pub window_calls: Vec<i32>,
    /// Where each call that gives rows starts, likewise, outside subqueries (`p_last_srf`).
    pub set_calls: Vec<i32>,
    /// Every aggregate call's location, in binding order.
    pub agg_calls: Vec<i32>,
    /// JOIN USING columns coerced to a common type: an error about one has no position, as
    /// the input column Postgres reports sits inside a coercion.
    pub merged: Vec<ColId>,
    /// Slots whose literals a decision compared ([`Binder::same`]): bound as plain constants.
    pub pinned: std::cell::RefCell<Vec<u32>>,
}

/// The deepest expression nesting bound before `54001`. Postgres's analyser, on its default
/// `max_stack_depth`, accepts a `+` chain of 8,164 terms and refuses one of 8,203
/// (`tests/oracle/depth.sql`); this sits between, above the 3,300 nested subqueries and `abs`
/// nested 4,900 deep that it also accepts, and inside [`crate::STACK_BYTES`].
pub const MAX_DEPTH: u32 = 8_200;

/// Binds one parsed statement. `param_types` declares `$1..` (zero for unknown), as a
/// protocol `Parse` message does; the rest are inferred.
pub fn bind(
    catalog: &dyn Catalog,
    settings: &Settings,
    sql: &str,
    raw: &RawStmt,
    param_types: Option<&[SqlType]>,
) -> SqlResult<Bound> {
    let mut b = Binder::new(catalog, settings, sql);
    b.no_params = param_types.is_none();
    b.params = (param_types.unwrap_or_default().iter())
        .map(|t| (t.oid != 0).then_some(*t))
        .collect();
    let node = raw
        .stmt
        .as_deref()
        .and_then(|n| n.node.as_ref())
        .ok_or_else(|| SqlError::new(SqlState::SYNTAX_ERROR, "empty statement"))?;
    let stmt = match node {
        N::SelectStmt(s) => {
            let (rel, output) = b.select_stmt(s, false)?;
            Statement::Select { rel, output }
        }
        N::InsertStmt(s) => b.insert(s)?,
        N::UpdateStmt(s) => b.update(s)?,
        N::DeleteStmt(s) => b.delete(s)?,
        other => return Err(SqlError::unsupported(names::statement(other))),
    };
    let params = b.finish_params()?;
    if let Some(e) = b.pending {
        return Err(e);
    }
    let mut stmt = stmt;
    let pinned = b.pinned.into_inner();
    if !pinned.is_empty() {
        crate::plan::generic::for_each_expr(&mut stmt, &mut |e| dml::unslot(e, &pinned));
    }
    Ok(Bound {
        stmt,
        params,
        next_col: b.next_col,
        sizes: Sizes::default(),
    })
}

/// Binds the `DEFAULT` that `CREATE TABLE` gives `column`, where `sql` holds it, as
/// `cookDefault` does.
pub(crate) fn bind_default(sql: &str, default: &Node, column: &ColumnDef) -> SqlResult<Expr> {
    let (catalog, settings) = (crate::MemCatalog::new(), Settings::default());
    let mut b = Binder::new(&catalog, &settings, sql);
    b.clause = Clause::Default;
    let e = b.expr(default)?;
    let from = e.ty().oid;
    let e = b.assign(e, column.ty, &column.name, -1).map_err(|e| {
        if e.code != SqlState::DATATYPE_MISMATCH {
            return e;
        }
        SqlError::new(
            SqlState::DATATYPE_MISMATCH,
            format!(
                "column \"{}\" is of type {} but default expression is of type {}",
                column.name,
                type_name(column.ty.oid),
                type_name(from)
            ),
        )
        .with_hint("You will need to rewrite or cast the expression.")
    })?;
    b.pending.map_or(Ok(e), Err)
}

impl<'a> Binder<'a> {
    fn new(catalog: &'a dyn Catalog, settings: &'a Settings, sql: &'a str) -> Self {
        Binder {
            catalog,
            settings,
            sql,
            next_col: 0,
            params: Vec::new(),
            untyped_at: std::collections::BTreeMap::new(),
            no_params: false,
            untyped: Vec::new(),
            bare: Vec::new(),
            written: Vec::new(),
            scopes: Vec::new(),
            clause: Clause::Other,
            names: Names::default(),
            depth: 0,
            with_level: 0,
            next_with: 0,
            pending: None,
            window_calls: Vec::new(),
            set_calls: Vec::new(),
            agg_calls: Vec::new(),
            merged: Vec::new(),
            pinned: std::cell::RefCell::default(),
        }
    }
}

impl Binder<'_> {
    /// Refuses `feature` once analysis ends, unless an error comes first.
    pub(crate) fn refuse_later(&mut self, feature: &str) {
        self.pending
            .get_or_insert_with(|| SqlError::unsupported(feature));
    }

    /// A fresh column id with a name for messages.
    pub fn new_col(&mut self, rel: &str, name: &str) -> ColId {
        let id = self.next_col;
        self.next_col += 1;
        self.names.push(rel, name);
        id
    }

    /// An error at a parse-tree location.
    pub fn err_at(&self, code: SqlState, msg: impl Into<String>, location: i32) -> SqlError {
        SqlError::at(code, msg, self.sql, location)
    }

    /// The innermost scope.
    pub fn scope(&mut self) -> &mut Scope {
        if self.scopes.is_empty() {
            self.scopes.push(Scope::default());
        }
        let n = self.scopes.len() - 1;
        &mut self.scopes[n]
    }

    /// Records `$n`'s type when first resolved; a second, different one is Postgres's
    /// `42P08`.
    pub fn set_param(&mut self, n: u32, ty: SqlType, location: i32) -> SqlResult<SqlType> {
        let i = n as usize - 1;
        if self.params.len() <= i {
            self.params.resize(i + 1, None);
        }
        match self.params[i] {
            None => {
                self.params[i] = Some(SqlType::new(ty.oid));
                Ok(SqlType::new(ty.oid))
            }
            Some(t) if t.oid == ty.oid || ty.oid == UNKNOWN => Ok(t),
            Some(t) => Err(self
                .err_at(
                    SqlState(*b"42P08"),
                    format!("inconsistent types deduced for parameter ${n}"),
                    location,
                )
                .with_detail(format!("{} versus {}", type_name(t.oid), type_name(ty.oid)))),
        }
    }

    /// Leaves `e` as it is if it is a parameter without a type, for `finish_params` to
    /// refuse, and says whether it is one.
    pub(crate) fn leave_untyped(&mut self, e: &Expr) -> bool {
        match e {
            Expr::Param { n, ty } if ty.oid == UNKNOWN => {
                self.untyped.push(*n);
                true
            }
            _ => false,
        }
    }

    /// `check_variable_parameters`: every `$n` up to the highest has a type, and had it
    /// wherever it is used.
    fn finish_params(&self) -> SqlResult<Vec<SqlType>> {
        let message = |n: usize| format!("could not determine data type of parameter ${n}");
        for n in &self.untyped {
            let ty = self.params.get(*n as usize - 1).copied().flatten();
            if ty.is_some_and(|t| t.oid != UNKNOWN) {
                let at = self.untyped_at.get(n).copied().unwrap_or(-1);
                return Err(self.err_at(SqlState(*b"42P08"), message(*n as usize), at));
            }
        }
        self.params
            .iter()
            .enumerate()
            .map(|(i, t)| match t {
                Some(t) if t.oid != UNKNOWN => Ok(*t),
                _ => Err(SqlError::new(
                    SqlState::INDETERMINATE_DATATYPE,
                    message(i + 1),
                )),
            })
            .collect()
    }

    /// Resolves a table name through `search_path`, raising Postgres's `42P01`.
    pub fn table(&self, schema: &str, name: &str, location: i32) -> SqlResult<Arc<TableDef>> {
        let found = if schema.is_empty() {
            self.settings
                .search_path
                .iter()
                .find_map(|s| self.catalog.table(s, name))
        } else {
            // parserOpenTable looks the name up with missing_ok, so a missing schema reads as a
            // missing relation.
            self.catalog.table(schema, name)
        };
        let system = matches!(schema, "" | "pg_catalog" | "information_schema")
            && crate::pgcat::pg().system_relations.contains(name);
        if found.is_none() && system {
            return Err(SqlError::unsupported("system catalogs"));
        }
        found.ok_or_else(|| {
            let shown = if schema.is_empty() {
                name.to_string()
            } else {
                format!("{schema}.{name}")
            };
            let message = format!("relation \"{shown}\" does not exist");
            let e = self.err_at(SqlState::UNDEFINED_TABLE, message, location);
            match schema.is_empty() && self.is_later(name) {
                true => e
                    .with_detail(format!(
                        "There is a WITH item named \"{name}\", but it cannot be referenced from this part of the query."
                    ))
                    .with_hint("Use WITH RECURSIVE, or re-order the WITH items to remove forward references."),
                false => e,
            }
        })
    }
}

/// The node inside a `Node`, if any.
pub fn inner(n: &Node) -> Option<&N> {
    n.node.as_ref()
}

/// A `String` node's text.
pub fn string(n: &Node) -> Option<&str> {
    match inner(n)? {
        N::String(s) => Some(&s.sval),
        _ => None,
    }
}

/// A name list's last element, as Postgres reads function and type names.
pub(crate) fn last_name(names: &[Node]) -> &str {
    names.last().and_then(string).unwrap_or("")
}

/// A name list's schema qualifier, if any.
pub(crate) fn qualifier(names: &[Node]) -> Option<&str> {
    (names.len() >= 2)
        .then(|| string(&names[names.len() - 2]))
        .flatten()
}

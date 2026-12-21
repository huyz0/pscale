//! Binding: Postgres's parse analysis (`analyze.c` and the `parse_*.c` files it calls) for the
//! supported subset. Names resolve through the [`Catalog`], types and operators through
//! `resolve`; the output is a [`Bound`] statement whose describe answers what
//! Postgres's `RowDescription` and `ParameterDescription` would.

mod agg;
mod call;
mod coerce;
mod common;
mod dml;
mod expr;
mod from;
mod grouping;
mod missing;
mod names;
mod ops;
mod select;
mod target;
mod update;
mod values;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{Node, RawStmt};

use crate::catalog::{Catalog, TableDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Rel};
use crate::types::{SqlType, UNKNOWN, type_name};
pub use names::Names;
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

/// A column a name can resolve to.
#[derive(Clone, Debug)]
pub(crate) struct ScopeCol {
    pub name: std::sync::Arc<str>,
    pub id: ColId,
    pub ty: SqlType,
}

/// A range-table entry as a namespace item: what `alias.col` and `col` can reach.
#[derive(Clone, Debug)]
pub(crate) struct Item {
    /// The name it is reached by: its alias, else the table's name; `None` for an unaliased
    /// join.
    pub name: Option<String>,
    /// The table's own name when the item is a table, whatever its alias.
    pub table: Option<String>,
    /// Its columns.
    pub cols: Vec<ScopeCol>,
    /// Reachable as `name.col`.
    pub rel_visible: bool,
    /// Its columns reachable unqualified.
    pub cols_visible: bool,
    /// A join's own entry, which the column hints skip as Postgres skips `RTE_JOIN`.
    pub join: bool,
}

/// Where an aggregate may appear, for Postgres's messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Clause {
    Select,
    Where,
    JoinOn,
    Having,
    GroupBy,
    OrderBy,
    Limit,
    Offset,
    Values,
    Returning,
    UpdateSet,
    Filter,
    Other,
}

impl Clause {
    fn aggregate_error(self) -> Option<&'static str> {
        Some(match self {
            Clause::Where => "aggregate functions are not allowed in WHERE",
            Clause::JoinOn => "aggregate functions are not allowed in JOIN conditions",
            Clause::GroupBy => "aggregate functions are not allowed in GROUP BY",
            Clause::Limit => "aggregate functions are not allowed in LIMIT",
            Clause::Offset => "aggregate functions are not allowed in OFFSET",
            Clause::Values => "aggregate functions are not allowed in VALUES",
            Clause::Returning => "aggregate functions are not allowed in RETURNING",
            Clause::UpdateSet => "aggregate functions are not allowed in UPDATE",
            Clause::Filter => "aggregate functions are not allowed in FILTER",
            Clause::Select | Clause::Having | Clause::OrderBy | Clause::Other => return None,
        })
    }

    /// transformWindowFuncCall's refusal of a window function in this clause.
    fn window_error(self) -> Option<&'static str> {
        Some(match self {
            Clause::Where => "window functions are not allowed in WHERE",
            Clause::JoinOn => "window functions are not allowed in JOIN conditions",
            Clause::GroupBy => "window functions are not allowed in GROUP BY",
            Clause::Having => "window functions are not allowed in HAVING",
            Clause::Limit => "window functions are not allowed in LIMIT",
            Clause::Offset => "window functions are not allowed in OFFSET",
            Clause::Values => "window functions are not allowed in VALUES",
            Clause::Returning => "window functions are not allowed in RETURNING",
            Clause::UpdateSet => "window functions are not allowed in UPDATE",
            Clause::Filter => "window functions are not allowed in FILTER",
            Clause::Select | Clause::OrderBy | Clause::Other => return None,
        })
    }
}

/// One query level's names and aggregates.
#[derive(Debug, Default)]
pub(crate) struct Scope {
    pub items: Vec<Item>,
    pub aggs: Vec<crate::ir::AggCall>,
    /// Set while binding an aggregate's arguments, to refuse nesting.
    pub in_agg: bool,
    /// Whether any expression of this level read a column of an outer level.
    pub outer_ref: bool,
    /// FROM items bound so far but not yet visible, for errorMissingRTE's search.
    /// Each with whether a LATERAL could reach it (`p_lateral_only && p_lateral_ok`).
    pub hidden: Vec<(Item, bool)>,
    /// Items a LATERAL reference may not reach: the left side of a RIGHT or FULL join
    /// (check_lateral_ref_ok).
    pub blocked: Vec<Item>,
}

/// The binder's state for one statement.
pub(crate) struct Binder<'a> {
    pub catalog: &'a dyn Catalog,
    pub settings: &'a Settings,
    pub sql: &'a str,
    next_col: ColId,
    /// Each `$n`'s type, once known.
    pub params: Vec<Option<SqlType>>,
    /// Query levels, innermost last.
    pub scopes: Vec<Scope>,
    /// The clause being bound, for the aggregate rules.
    pub clause: Clause,
    /// Names for messages: `(relation, column)` per column id.
    pub names: Names,
    /// Nesting depth of expressions, against the stack.
    pub depth: u32,
    /// A refusal held until the statement is fully analysed, so that an error Postgres raises
    /// for the same statement wins over the `0A000`.
    pub pending: Option<SqlError>,
    /// Where each window function call bound so far starts, in the order they finished, so
    /// an expression can tell whether it holds one and where (`locate_windowfunc`).
    pub window_calls: Vec<i32>,
    /// Every aggregate call's location, in binding order.
    pub agg_calls: Vec<i32>,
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
    param_types: &[SqlType],
) -> SqlResult<Bound> {
    let mut b = Binder {
        catalog,
        settings,
        sql,
        next_col: 0,
        params: param_types
            .iter()
            .map(|t| (t.oid != 0).then_some(*t))
            .collect(),
        scopes: Vec::new(),
        clause: Clause::Other,
        names: Names::default(),
        depth: 0,
        pending: None,
        window_calls: Vec::new(),
        agg_calls: Vec::new(),
        pinned: std::cell::RefCell::default(),
    };
    let node = raw
        .stmt
        .as_deref()
        .and_then(|n| n.node.as_ref())
        .ok_or_else(|| SqlError::new(SqlState::SYNTAX_ERROR, "empty statement"))?;
    let stmt = match node {
        N::SelectStmt(s) => {
            let (rel, output) = b.select_stmt(s, None)?;
            Statement::Select { rel, output }
        }
        N::InsertStmt(s) => b.insert(s)?,
        N::UpdateStmt(s) => b.update(s)?,
        N::DeleteStmt(s) => b.delete(s)?,
        other => return Err(SqlError::unsupported(statement_name(other))),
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
    })
}

/// Postgres's command tag for a statement kind the binder does not take (`cmdtaglist.h`).
fn statement_name(node: &N) -> &'static str {
    match node {
        N::MergeStmt(_) => "MERGE",
        N::CreateStmt(_) => "CREATE TABLE",
        N::CreateTableAsStmt(_) => "CREATE TABLE AS",
        N::IndexStmt(_) => "CREATE INDEX",
        N::ViewStmt(_) => "CREATE VIEW",
        N::DropStmt(_) => "DROP",
        N::AlterTableStmt(_) => "ALTER TABLE",
        N::TruncateStmt(_) => "TRUNCATE TABLE",
        N::TransactionStmt(_) => "transaction control",
        N::VariableSetStmt(_) => "SET",
        N::VariableShowStmt(_) => "SHOW",
        N::ExplainStmt(_) => "EXPLAIN",
        N::CopyStmt(_) => "COPY",
        N::PrepareStmt(_) => "PREPARE",
        N::ExecuteStmt(_) => "EXECUTE",
        N::DeallocateStmt(_) => "DEALLOCATE",
        N::CallStmt(_) => "CALL",
        N::DoStmt(_) => "DO",
        N::LockStmt(_) => "LOCK TABLE",
        N::VacuumStmt(_) => "VACUUM",
        _ => "this statement",
    }
}

impl Binder<'_> {
    /// A fresh column id with a name for messages.
    /// Refuses `feature` once analysis ends, unless an error comes first.
    pub(crate) fn refuse_later(&mut self, feature: &str) {
        self.pending
            .get_or_insert_with(|| SqlError::unsupported(feature));
    }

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

    /// `check_variable_parameters`: every `$n` up to the highest has a type.
    fn finish_params(&self) -> SqlResult<Vec<SqlType>> {
        self.params
            .iter()
            .enumerate()
            .map(|(i, t)| match t {
                Some(t) if t.oid != UNKNOWN => Ok(*t),
                _ => Err(SqlError::new(
                    SqlState::INDETERMINATE_DATATYPE,
                    format!("could not determine data type of parameter ${}", i + 1),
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
            self.err_at(
                SqlState::UNDEFINED_TABLE,
                format!("relation \"{shown}\" does not exist"),
                location,
            )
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

/// A parse-tree node's location, where it has one.
pub fn location(n: &Node) -> i32 {
    match inner(n) {
        Some(N::ColumnRef(c)) => c.location,
        Some(N::AConst(c)) => c.location,
        Some(N::AExpr(e)) => e.location,
        Some(N::FuncCall(f)) => f.location,
        // exprLocation: the leftmost of the cast and its argument.
        Some(N::TypeCast(t)) => common::leftmost(t.location, t.arg.as_deref().map_or(-1, location)),
        Some(N::ParamRef(p)) => p.location,
        Some(N::BoolExpr(b)) => b.location,
        Some(N::SubLink(s)) => s.location,
        Some(N::CaseExpr(c)) => c.location,
        Some(N::CoalesceExpr(c)) => c.location,
        Some(N::NullTest(t)) => t.location,
        Some(N::BooleanTest(t)) => t.location,
        Some(N::ResTarget(r)) => r.location,
        Some(N::RangeVar(r)) => r.location,
        Some(N::SortBy(s)) => s.location,
        Some(N::MinMaxExpr(m)) => m.location,
        Some(N::SqlvalueFunction(f)) => f.location,
        Some(N::SetToDefault(d)) => d.location,
        _ => -1,
    }
}

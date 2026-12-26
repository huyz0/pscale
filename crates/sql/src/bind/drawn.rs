//! The query of a view as it was put together, which its plan does not tell any more: what
//! `pg_get_viewdef` writes back (`Query` and `RangeTblEntry` of `parsenodes.h`).
//!
//! The binder notes it only when it is asked to: each `FROM` item, side of a set operation and query
//! leaves what was drawn of it on a stack, from where the one that has it takes it.

mod note;

use std::sync::Arc;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{CteMaterialize, SetOperation};

use super::locks::Locked;
use super::record::RowType;
use super::window::{By, Window};
use super::{Binder, inner};
use crate::catalog::{Catalog, ViewDef};
use crate::error::{SqlError, SqlResult};
use crate::ir::{AggCall, ColId, Expr, JoinKind, WindowCall};
use crate::types::SqlType;
pub(in crate::bind) use note::Around;

/// A query.
#[derive(Debug, Default)]
pub(crate) struct Query {
    /// The queries of its `WITH`, and whether that is `RECURSIVE`.
    pub with: Vec<With>,
    pub recursive: bool,
    pub body: Body,
    pub order: Vec<By>,
    pub offset: Option<Expr>,
    pub limit: Option<Expr>,
    /// The items whose rows it locks.
    pub locks: Vec<Locked>,
}

/// What a query is but for the clauses around it.
#[derive(Debug)]
pub(crate) enum Body {
    /// A `SELECT`, or `VALUES`, which is one of the rows of an item of its own.
    Select(Box<Select>),
    /// A set operation.
    Set(Box<Side>),
}

impl Default for Body {
    fn default() -> Body {
        Body::Select(Box::default())
    }
}

/// A query of a `WITH`.
#[derive(Debug)]
pub(crate) struct With {
    pub name: String,
    /// The names that were given to its columns.
    pub columns: Vec<String>,
    pub materialized: CteMaterialize,
    pub query: Query,
}

/// A side of a set operation.
#[derive(Debug)]
pub(crate) enum Side {
    Query(Box<Query>),
    Both {
        op: SetOperation,
        all: bool,
        left: Box<Side>,
        right: Box<Side>,
    },
}

/// An entry of a select list, or one that `ORDER BY` or `GROUP BY` added and that is `junk`.
#[derive(Debug)]
pub(crate) struct Listed {
    pub expr: Expr,
    pub name: String,
    pub junk: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Select {
    pub targets: Vec<Listed>,
    pub distinct: bool,
    /// The targets of its `DISTINCT ON`.
    pub first_of: Vec<usize>,
    pub from: Vec<From>,
    pub filter: Option<Expr>,
    /// The targets that it groups by.
    pub groups: Vec<usize>,
    pub having: Option<Expr>,
    /// The aggregates and the window functions that its expressions have by their numbers.
    pub aggs: Vec<AggCall>,
    pub calls: Vec<(usize, WindowCall)>,
    /// Its windows, and the values that these have by their numbers.
    pub windows: Vec<Window>,
    pub keys: Vec<Expr>,
}

#[derive(Debug)]
pub(crate) enum From {
    Item(Box<Item>),
    Join(Box<Join>),
}

/// An item of `FROM` that is no join.
#[derive(Debug)]
pub(crate) struct Item {
    pub what: What,
    /// Whether it is `LATERAL`, or a function that reads an item before it all the same.
    pub lateral: bool,
    /// The alias, if it was given one.
    pub alias: Option<String>,
    /// Whether that names columns.
    pub names_columns: bool,
    /// What it is called without.
    pub name: String,
    pub cols: Vec<Column>,
}

/// A column of an item.
#[derive(Debug, Default)]
pub(crate) struct Column {
    /// None if the relation got it later, or it is gone.
    pub id: Option<ColId>,
    /// What it is called today, unless it is gone.
    pub name: Option<String>,
    /// Whether the query knew of it when the view was made.
    pub known: bool,
    /// What the alias calls it.
    pub given: Option<String>,
}

#[derive(Debug)]
pub(crate) enum What {
    /// A table, a view or a sequence, by its number, the schema and the name of today, and whether it
    /// is read without the tables that inherit from it.
    Relation {
        schema: String,
        name: String,
        only: bool,
    },
    Query(Box<Query>),
    /// A query of a `WITH`.
    With(String),
    Values(Vec<Vec<Expr>>),
    Functions {
        calls: Vec<Call>,
        ordinality: bool,
    },
}

/// A call in `FROM`, with the columns that the query says it gives, if it does.
#[derive(Debug)]
pub(crate) struct Call {
    pub expr: Expr,
    pub columns: Vec<(String, SqlType)>,
}

#[derive(Debug)]
pub(crate) struct Join {
    pub kind: JoinKind,
    pub left: From,
    pub right: From,
    pub using: Vec<Merged>,
    /// The alias of the merged columns.
    pub using_alias: Option<String>,
    pub on: Option<Expr>,
    /// The alias, and what it calls the first columns.
    pub alias: Option<(String, Vec<String>)>,
}

/// A column that `USING` makes of two: those, the one that stands for them, and their name.
#[derive(Debug)]
pub(crate) struct Merged {
    pub left: ColId,
    pub right: ColId,
    pub shown: ColId,
    pub name: String,
}

/// A query in an expression.
#[derive(Debug)]
pub(crate) struct Sublink {
    pub query: Query,
    /// Whether it is an `ARRAY(..)`.
    pub array: bool,
    /// What its rows are compared by, and whether all of them are, not any.
    pub compared: Option<(String, bool)>,
}

/// What was drawn and is not in its place yet.
#[derive(Debug, Default)]
pub(crate) struct Drawing {
    froms: Vec<From>,
    sides: Vec<Side>,
    queries: Vec<Query>,
    calls: Vec<Expr>,
    /// The queries in expressions, each in the place of its number.
    pub sublinks: Vec<Sublink>,
}

/// How the query of a view was put together.
#[derive(Debug)]
pub(crate) struct Drawn {
    pub query: Query,
    /// The queries in its expressions.
    pub sublinks: Vec<Sublink>,
    /// The row types that its records' modifiers are places of.
    pub rows: Vec<Arc<RowType>>,
}

/// Binds the query of `view` and gives how it was put together.
pub(crate) fn draw(catalog: &dyn Catalog, view: &ViewDef) -> SqlResult<Drawn> {
    let settings = super::Settings {
        search_path: view.search_path.clone(),
        standard_conforming_strings: true,
    };
    let parsed = crate::parse::parse(&view.query, true)?;
    let query = parsed.first().and_then(|s| s.stmt.as_deref());
    let Some(N::SelectStmt(query)) = query.and_then(inner) else {
        return Err(SqlError::unsupported("a view of no query"));
    };
    let mut b = Binder::new(catalog, &settings, &view.query);
    b.no_params = true;
    b.within.push(view.id);
    b.stored = Some(Arc::new(view.clone()));
    b.marks = true;
    b.drawing = Some(Box::default());
    b.select_stmt(query, false)?;
    let mut drawing = b.drawing.take().unwrap_or_default();
    let query = drawing.queries.pop().ok_or_else(lost)?;
    Ok(Drawn {
        query,
        sublinks: drawing.sublinks,
        rows: b.rows,
    })
}

fn lost() -> SqlError {
    SqlError::internal("a part of a view's query is not known")
}

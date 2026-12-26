//! Which views rows are written through (`view_query_is_auto_updatable`), and what their columns are of
//! the table or the view below.

use std::collections::BTreeMap;
use std::sync::Arc;

use pg_query::protobuf::SelectStmt;
use pg_query::protobuf::node::Node as N;

use super::relation::Relation;
use super::{Binder, Settings, inner};
use crate::catalog::{Catalog, ColumnDef, TableDef, ViewColumn, ViewDef};
use crate::error::SqlResult;
use crate::ir::{ColId, Expr, Rel};
use crate::types::OID;

/// Why a view is not written through.
pub(super) type Why = &'static str;

const DISTINCT: Why = "Views containing DISTINCT are not automatically updatable.";
const GROUP_BY: Why = "Views containing GROUP BY are not automatically updatable.";
const HAVING: Why = "Views containing HAVING are not automatically updatable.";
const SET_OPERATION: Why =
    "Views containing UNION, INTERSECT, or EXCEPT are not automatically updatable.";
const WITH: Why = "Views containing WITH are not automatically updatable.";
const LIMIT: Why = "Views containing LIMIT or OFFSET are not automatically updatable.";
const AGGREGATE: Why = "Views that return aggregate functions are not automatically updatable.";
const WINDOW: Why = "Views that return window functions are not automatically updatable.";
const SETS: Why = "Views that return set-returning functions are not automatically updatable.";
const NOT_ONE: Why =
    "Views that do not select from a single table or view are not automatically updatable.";
const NO_COLUMNS: Why = "Views that have no updatable columns are not automatically updatable.";

/// Why a column of one is not written.
const NOT_OF_BASE: Why =
    "View columns that are not columns of their base relation are not updatable.";
const OF_SYSTEM: Why = "View columns that refer to system columns are not updatable.";

/// What columns stand for.
pub(super) type Values = BTreeMap<ColId, Expr>;

/// Puts what the columns in `values` stand for into `e`, a query's own.
fn put_values(e: &mut Expr, values: &Values) {
    // The text of the query holds all of it.
    let mut room = usize::MAX;
    e.put(&|id| Ok(values.get(&id)), &mut room);
}

/// A view that takes each of its rows from one of a table's or another view's.
pub(super) struct Simple {
    pub(super) over: Relation,
    /// What stands for the columns of that in the expressions.
    pub(super) ids: Vec<ColId>,
    /// The view's columns.
    pub(super) columns: Vec<Expr>,
    pub(super) pred: Option<Expr>,
}

impl Simple {
    /// The column that the view's column at `at` is, or why it is none.
    fn base(&self, at: usize) -> Result<usize, Why> {
        match &self.columns[at] {
            Expr::Col { id, .. } => {
                let at = self.ids.iter().position(|i| i == id);
                at.ok_or(NOT_OF_BASE)
            }
            // As `Binder::system_column` has it.
            Expr::Case { whens, ty, .. }
                if ty.oid == OID
                    && let [(Expr::IsNull { arg, negated: true }, Expr::Cast { .. })] =
                        &whens[..]
                    && matches!(**arg, Expr::Col { .. }) =>
            {
                Err(OF_SYSTEM)
            }
            _ => Err(NOT_OF_BASE),
        }
    }

    /// The same for each.
    pub(super) fn bases(&self) -> Vec<Result<usize, Why>> {
        (0..self.columns.len()).map(|at| self.base(at)).collect()
    }
}

/// A scan's table and columns, what the columns above are over those, and what is tested.
type Peeled = (Arc<TableDef>, Vec<ColId>, Values, Vec<Expr>);

/// The one scan that `rel` reads, below nothing but filters, sorts and projections.
fn peel(rel: Rel) -> Option<Peeled> {
    Some(match rel {
        Rel::Scan { table, cols } => (table, cols, Values::new(), Vec::new()),
        Rel::Sort { input, .. } => peel(*input)?,
        Rel::Filter { input, mut pred } => {
            let (table, cols, values, mut tests) = peel(*input)?;
            put_values(&mut pred, &values);
            tests.push(pred);
            (table, cols, values, tests)
        }
        Rel::Project { input, exprs } => {
            let (table, cols, mut values, tests) = peel(*input)?;
            let exprs = exprs.into_iter().map(|(id, mut e)| {
                put_values(&mut e, &values);
                (id, e)
            });
            let exprs: Vec<_> = exprs.collect();
            values.extend(exprs);
            (table, cols, values, tests)
        }
        _ => return None,
    })
}

/// `view_query_is_auto_updatable`, as far as the statement says.
fn as_written(s: &SelectStmt) -> Option<Why> {
    [
        (!s.distinct_clause.is_empty(), DISTINCT),
        (!s.group_clause.is_empty(), GROUP_BY),
        (s.having_clause.is_some(), HAVING),
        (super::setops::is_set_operation(s), SET_OPERATION),
        (s.with_clause.is_some(), WITH),
        (s.limit_count.is_some() || s.limit_offset.is_some(), LIMIT),
    ]
    .into_iter()
    .find_map(|(is, why)| is.then_some(why))
}

/// What the select list has that a view that is written through has not.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Calls {
    aggregates: bool,
    windows: bool,
    sets: bool,
}

impl Binder<'_> {
    /// Notes the calls of the outermost query of a view that may be written through.
    pub(super) fn note_calls(&mut self, targets: &[super::target::Target]) {
        if self.scopes.len() != 1 || self.calls.is_none() {
            return;
        }
        let scope = self.scope();
        let (aggregates, windows) = (!scope.aggs.is_empty(), !scope.windows.calls.is_empty());
        self.calls = Some(Calls {
            aggregates,
            windows,
            sets: targets.iter().any(|t| t.expr.gives_rows()),
        });
    }

    /// Takes `query`, the whole one of a view, apart; it is bound with nothing else before it. `sets`:
    /// some column has to be one of the relation below.
    fn simple(&mut self, query: &SelectStmt, sets: bool) -> SqlResult<Result<Simple, Why>> {
        if let Some(why) = as_written(query) {
            return Ok(Err(why));
        }
        self.calls = Some(Calls::default());
        let (rel, output) = self.select_stmt(query, false)?;
        let calls = self.calls.take().unwrap_or_default();
        let found = [
            (calls.aggregates, AGGREGATE),
            (calls.windows, WINDOW),
            (calls.sets, SETS),
        ];
        if let Some((_, why)) = found.into_iter().find(|(is, _)| *is) {
            return Ok(Err(why));
        }
        let one = match &query.from_clause[..] {
            [one] => matches!(inner(one), Some(N::RangeVar(_))),
            _ => false,
        };
        let Some((table, ids, values, tests)) = one.then(|| peel(rel)).flatten() else {
            return Ok(Err(NOT_ONE));
        };
        if table.is_materialized() {
            return Ok(Err(NOT_ONE));
        }
        let column = |id: &ColId, ty| {
            let value = values.get(id).cloned();
            value.unwrap_or(Expr::Col { id: *id, ty })
        };
        let columns = output.iter().map(|c| column(&c.id, c.ty)).collect();
        // By the names that it has now, not when the view was made.
        let system = matches!(&*table.schema, "pg_catalog" | "information_schema");
        let by_name = || self.catalog.view(&table.schema, &table.name);
        let view = self.catalog.view_by_id(table.id);
        let over = match view.or_else(|| system.then(by_name).flatten()) {
            // One that every database has does not say what its columns are.
            Some(view) if view.columns.is_empty() => {
                let columns = table.columns.iter().map(|c| ViewColumn {
                    name: Arc::clone(&c.name),
                    ty: c.ty,
                    default: None,
                });
                Relation::View(Arc::new(ViewDef {
                    columns: columns.collect(),
                    ..(*view).clone()
                }))
            }
            Some(view) => Relation::View(view),
            None => Relation::Table(self.catalog.table_by_id(table.id).unwrap_or(table)),
        };
        let simple = Simple {
            over,
            ids,
            columns,
            pred: tests.into_iter().reduce(|a, b| Expr::And(vec![a, b])),
        };
        let none = sets && simple.bases().iter().all(Result::is_err);
        Ok(if none { Err(NO_COLUMNS) } else { Ok(simple) })
    }

    /// `view` as if it were a table.
    pub(super) fn view_as_table(&mut self, view: &Arc<ViewDef>) -> SqlResult<Arc<TableDef>> {
        let mut table = view.as_table();
        if table.columns.is_empty() {
            let columns = self.view(view)?.1.into_iter().map(|c| ColumnDef {
                name: c.name.into(),
                ty: c.ty,
                not_null: false,
                old_nulls: false,
                default: None,
                identity: None,
                stats: None,
            });
            table.columns = columns.collect();
        }
        Ok(Arc::new(table))
    }

    /// The same of `view`.
    pub(super) fn simple_view(
        &mut self,
        view: &Arc<ViewDef>,
        sets: bool,
    ) -> SqlResult<Result<Simple, Why>> {
        self.in_view(view, |b, query| {
            let mut simple = match b.simple(query, sets)? {
                Ok(simple) => simple,
                Err(why) => return Ok(Err(why)),
            };
            for e in simple.columns.iter_mut().chain(&mut simple.pred) {
                b.settle(e)?;
            }
            Ok(Ok(simple))
        })
    }
}

/// Why rows are not written through `view`, if they are not.
pub fn not_updatable(catalog: &dyn Catalog, view: &ViewDef) -> SqlResult<Option<Why>> {
    let settings = Settings::default();
    let mut b = Binder::new(catalog, &settings, "");
    Ok(b.simple_view(&Arc::new(view.clone()), true)?.err())
}

/// The same for the view that is to be made of `query`, whose text is `sql`.
pub(crate) fn new_not_updatable(
    catalog: &dyn Catalog,
    settings: &Settings,
    sql: &str,
    query: &SelectStmt,
) -> SqlResult<Option<Why>> {
    let mut b = Binder::new(catalog, settings, sql);
    b.no_params = true;
    Ok(b.simple(query, true)?.err())
}

/// What is done to a view's rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Updatable {
    /// Whether rows are updated and inserted: as far as columns were asked for, one of them is a
    /// table's.
    pub writes: bool,
    /// Whether they are deleted.
    pub deletes: bool,
}

/// What is done to the rows of `view`, or to those of its columns at `columns` (`relation_is_updatable`).
pub fn updatable(
    catalog: &dyn Catalog,
    view: &Arc<ViewDef>,
    columns: Option<Vec<usize>>,
) -> SqlResult<Updatable> {
    let settings = Settings::default();
    let (mut view, mut columns) = (Arc::clone(view), columns);
    let mut met = Vec::new();
    let mut out = Updatable {
        writes: true,
        deletes: true,
    };
    loop {
        if met.contains(&view.id) {
            return Ok(Updatable::default());
        }
        met.push(view.id);
        let mut b = Binder::new(catalog, &settings, "");
        let Ok(simple) = b.simple_view(&view, false)? else {
            return Ok(Updatable::default());
        };
        let bases = simple.bases().into_iter().enumerate();
        let asked = |at: &usize| columns.as_ref().is_none_or(|c| c.contains(at));
        let below = bases.filter(|(at, _)| asked(at));
        let below: Vec<usize> = below.filter_map(|(_, base)| base.ok()).collect();
        out.writes &= !below.is_empty();
        match simple.over {
            Relation::Table(_) => return Ok(out),
            Relation::View(next) => view = next,
        }
        columns = Some(below);
    }
}

//! A planned statement in the form its runner wants: a query to pull rows from, and for a
//! writing statement the queries around the write. The runner owns locks and writes; everything
//! that evaluates an expression is a query for the executor.

use std::sync::Arc;

use pscale_exec::expr::Expr as X;
use pscale_exec::ops::Ready;
use pscale_exec::plan::{
    self, InitValue, Joined, KeyPart, PhysicalPlan as P, Query, TableRef, range_tests,
};
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::{Datum, Field};

use super::PlanSettings;
use crate::bind::copy::{CopyFrom, copy_from};
use crate::bind::execute::{Given, values_of};
use crate::bind::{Settings, Statement};
use crate::catalog::Catalog;
use crate::error::{SqlError, SqlResult};
use crate::types::SqlType;
use crate::utility::Given as Written;

mod with;

/// The table id a [`Write::recheck`] query reads the one changed row under.
pub const CHANGED_ROW: u32 = u32::MAX;
/// The table id a [`Write::returning`] query reads the written rows under.
pub const WRITTEN_ROWS: u32 = u32::MAX - 1;
/// The table id under which it reads the [`Write::beside`] values of that row.
pub const BESIDE_ROW: u32 = u32::MAX - 2;
/// The table id under which [`DoUpdate::source`] reads the rows that others are in the way of.
pub const MET_ROWS: u32 = u32::MAX - 3;
/// The table id that `COPY FROM` reads its rows under.
pub const COPIED_ROWS: u32 = u32::MAX - 4;

/// What to run.
#[derive(Clone, Debug)]
pub enum Program {
    /// Rows for the client.
    Read(Arc<Ready>),
    /// `INSERT`, `UPDATE` or `DELETE`.
    Write(Arc<Write>),
    /// A statement whose `WITH` writes.
    With(Arc<With>),
}

/// A statement with writes in its `WITH`: all of it sees the tables as they were before it, and all
/// its queries have the same init values. The init value that stands for the rows of a write gets
/// them from whoever runs it ([`pscale_exec::ops::Run::give_rows`]).
#[derive(Clone, Debug)]
pub struct With {
    /// The writes whose rows the statement reads, in the order to run them in.
    pub before: Vec<Part>,
    /// The statement: a [`Program::Read`] or a [`Program::Write`].
    pub main: Program,
    /// Those whose rows it does not read. They run once it has written, as Postgres has it.
    pub after: Vec<Part>,
}

impl With {
    /// The tables whose rows it may change or delete.
    pub fn changes(&self) -> Vec<u64> {
        let updates = |w: &Write| w.conflict.as_ref().is_some_and(|c| c.update.is_some());
        let changes = |w: &&Arc<Write>| w.kind != WriteKind::Insert || updates(w);
        self.writes().filter(changes).map(|w| w.table.id).collect()
    }

    /// Its writes, those of the `WITH` first.
    pub fn writes(&self) -> impl Iterator<Item = &Arc<Write>> {
        let main = match &self.main {
            Program::Write(w) => Some(w),
            _ => None,
        };
        let parts = self.before.iter().chain(&self.after);
        parts.map(|p| &p.write).chain(main)
    }
}

/// A write in a `WITH`.
#[derive(Clone, Debug)]
pub struct Part {
    /// The init value that its `RETURNING` rows are.
    pub init: usize,
    /// What the query is called.
    pub name: Arc<str>,
    /// The write.
    pub write: Arc<Write>,
}

/// Which write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteKind {
    /// The source yields the new rows, and which `CHECK` each breaks if there is one.
    Insert,
    /// The source yields each old row, what it is joined to, then a new value for each of these
    /// columns, and which `CHECK` the new row breaks if there is one.
    Update(Vec<usize>),
    /// The source yields the old rows, and what they are joined to.
    Delete,
}

/// A writing statement.
#[derive(Clone, Debug)]
pub struct Write {
    /// Which.
    pub kind: WriteKind,
    /// The table.
    pub table: TableRef,
    /// Whether the last column of `source` and `recheck` is the number of the first `CHECK` that
    /// the new row breaks, or null; or one below zero, for the view among `options` whose
    /// `WITH CHECK OPTION` the row fails, -1 for the first.
    pub checked: bool,
    /// The names of those views.
    pub options: Vec<String>,
    /// What the rows of `source`, `recheck` and [`WRITTEN_ROWS`] have behind the table's columns:
    /// those of the tables of `FROM` or `USING` that are read.
    pub beside: Vec<Field>,
    /// Whether there are such tables: the source may then have a row several times.
    pub joined: bool,
    /// Of an insert: what it does with a row that another is in the way of.
    pub conflict: Option<OnConflict>,
    /// The rows: whole rows of the table, as `kind` says. The queries below have the same init
    /// values and go on with those that it computed.
    pub source: Arc<Ready>,
    /// The same over the rows of [`CHANGED_ROW`] alone, which is one that changed after the
    /// source read it: Postgres's `EvalPlanQual`. None for an insert.
    pub recheck: Option<Arc<Ready>>,
    /// The `RETURNING` columns over the written rows, read from [`WRITTEN_ROWS`].
    pub returning: Option<Arc<Ready>>,
}

/// How the rows that `COPY FROM` reads go into the table.
#[derive(Clone, Debug)]
pub struct CopyPlan {
    /// The write, whose source reads them.
    pub write: Arc<Write>,
    /// The table that they are to it, of the id [`COPIED_ROWS`].
    pub read: TableRef,
}

/// Plans what goes into the table for the rows that `COPY FROM` reads.
pub fn plan_copy(
    catalog: &dyn Catalog,
    settings: &Settings,
    plan_settings: &PlanSettings,
    copy: &CopyFrom<'_>,
) -> SqlResult<CopyPlan> {
    let bound = copy_from(catalog, settings, copy)?;
    match super::plan_generic(bound, plan_settings)?.program {
        Program::Write(write) => Ok(CopyPlan {
            write,
            read: super::table_ref(&copy.read())?,
        }),
        _ => Err(SqlError::internal("a COPY that writes nothing")),
    }
}

/// The values that an `EXECUTE` gives.
#[derive(Debug)]
pub enum Values {
    /// They are literals: here they are.
    Row(Vec<Datum>),
    /// The query of one row that they are, and its parameters.
    Query(Arc<Ready>, Vec<Datum>),
}

/// Plans `values`, which an `EXECUTE` gives to parameters of `types`; literals are read under `env`.
pub fn plan_values(
    catalog: &dyn Catalog,
    settings: &Settings,
    plan_settings: &PlanSettings,
    values: &Written,
    types: &[SqlType],
    env: &Env<'_>,
) -> SqlResult<Values> {
    Ok(match values_of(catalog, settings, values, types, env)? {
        Given::Row(row) => Values::Row(row),
        Given::Query(bound, params) => {
            let plan = super::plan_generic(*bound, plan_settings)?;
            Values::Query(plan.query, params)
        }
    })
}

/// `ON CONFLICT`.
#[derive(Clone, Debug)]
pub struct OnConflict {
    /// The unique indexes whose keys count, 0 for the primary key; `None` for all of the table's.
    pub arbiters: Option<Vec<u32>>,
    /// `DO UPDATE`.
    pub update: Option<DoUpdate>,
}

/// The update of the rows in the way.
#[derive(Clone, Debug)]
pub struct DoUpdate {
    /// What the statement calls the table, if not by its name.
    pub alias: Option<String>,
    /// The columns it sets.
    pub columns: Vec<usize>,
    /// What [`MET_ROWS`] has: the row in the way, an `int4` that is the row's number, and the row
    /// that was to be inserted.
    pub met: Vec<Field>,
    /// Yields, for each of them that is updated, the row in the way, its number, a new value for each
    /// of `columns`, and which `CHECK` the new row breaks if there is one. It has the init values of
    /// [`Write::source`].
    pub source: Arc<Ready>,
}

impl DoUpdate {
    fn new(update: &P, ready: impl Fn(P) -> Arc<Ready>) -> SqlResult<DoUpdate> {
        let P::Update {
            table,
            assignments,
            source,
            check,
            ..
        } = update
        else {
            return Err(SqlError::internal("DO UPDATE is no update"));
        };
        // The number, the first of the columns behind the table's, stays.
        let width = table.columns.len() + 1;
        let place = Field::new("", pscale_exec::types::SqlType::INT4, false);
        let row = &table.columns[..];
        Ok(DoUpdate {
            alias: table.alias.clone(),
            columns: assignments.iter().map(|(c, _)| *c).collect(),
            met: [row, &[place], row].concat(),
            source: ready(with_values(source, width, assignments, check.as_ref())),
        })
    }
}

/// The views whose `WITH CHECK OPTION` the writes of a statement are tested for.
#[derive(Clone, Debug, Default)]
pub struct Views {
    /// Those of the write that is an init value, or of the statement's own.
    all: Vec<(Option<usize>, Vec<String>)>,
}

impl Views {
    pub(super) fn add(&mut self, write: Option<usize>, stmt: &Statement) {
        if !stmt.options().is_empty() {
            self.all.push((write, stmt.options().to_vec()));
        }
    }

    /// `by` init values were placed before all others.
    pub(super) fn shift(&mut self, by: usize) {
        let writes = self.all.iter_mut().filter_map(|(w, _)| w.as_mut());
        writes.for_each(|w| *w += by);
    }

    fn of(&self, write: Option<usize>) -> &[String] {
        let found = self.all.iter().find(|(w, _)| *w == write);
        found.map_or(&[], |(_, views)| views)
    }
}

impl Program {
    /// Splits `query`, whose writes are tested for `views` as [`Write::checked`] says.
    pub fn new(query: &Arc<Ready>, views: &Views) -> SqlResult<Program> {
        let is_write = |v: &InitValue| matches!(v, InitValue::Write(..));
        match query.init.iter().any(is_write) {
            true => with::split(query, views),
            false => Program::one(query, false, views.of(None)),
        }
    }

    /// Splits `query`, whose writes are its root alone; `lends` if others go on with its init values.
    fn one(query: &Arc<Ready>, lends: bool, options: &[String]) -> SqlResult<Program> {
        let part = |root: P| Query {
            init: query.init.clone(),
            root,
        };
        let ready = |root: P| match lends {
            true => Arc::new(Ready::lending(part(root))),
            false => Arc::new(Ready::new(part(root))),
        };
        let mut checked = false;
        let mut joined = &None;
        let mut conflict = None;
        let (kind, table, source, returning) = match &query.root {
            P::Insert {
                table,
                source,
                returning,
                check,
                conflict: c,
                ..
            } => {
                let of = |c: &plan::OnConflict| {
                    let update = c.update.as_ref().map(|u| DoUpdate::new(u, ready));
                    SqlResult::Ok(OnConflict {
                        arbiters: c.arbiters.clone(),
                        update: update.transpose()?,
                    })
                };
                conflict = c.as_deref().map(of).transpose()?;
                let source = match check {
                    Some(e) => with(source, table.columns.len(), [e.clone()]),
                    None => (**source).clone(),
                };
                checked = check.is_some();
                (WriteKind::Insert, table, source, returning)
            }
            P::Update {
                table,
                assignments,
                source,
                returning,
                check,
                joined: j,
            } => {
                joined = j;
                let width = table.columns.len() + width(j);
                let source = with_values(source, width, assignments, check.as_ref());
                checked = check.is_some();
                let columns = assignments.iter().map(|(c, _)| *c).collect();
                (WriteKind::Update(columns), table, source, returning)
            }
            P::Delete {
                table,
                source,
                returning,
                joined: j,
            } => {
                joined = j;
                (WriteKind::Delete, table, (**source).clone(), returning)
            }
            _ => return Ok(Program::Read(Arc::clone(query))),
        };
        let recheck = if let (
            Some(j),
            P::Update {
                assignments, check, ..
            },
        ) = (joined, &query.root)
        {
            let width = table.columns.len() + j.columns.len();
            let recheck = j.recheck.as_ref();
            recheck.map(|r| ready(with_values(r, width, assignments, check.as_ref())))
        } else if let Some(j) = joined {
            j.recheck.clone().map(ready)
        } else if kind == WriteKind::Insert {
            None
        } else {
            let mut root = source.clone();
            *target(&mut root, table.id)? = P::SeqScan {
                table: TableRef {
                    id: u64::from(CHANGED_ROW),
                    ..table.clone()
                },
                projection: match target(&mut source.clone(), table.id)? {
                    P::SeqScan { projection, .. }
                    | P::IndexScan { projection, .. }
                    | P::IndexProbe { projection, .. }
                    | P::PkGet { projection, .. } => std::mem::take(projection),
                    _ => Vec::new(),
                },
                filter: test_of(target(&mut source.clone(), table.id)?),
            };
            Some(ready(root))
        };
        let beside = joined.as_ref().map_or_else(Vec::new, |j| j.columns.clone());
        let returning = (!returning.is_empty()).then(|| {
            let columns = [&table.columns[..], &beside].concat();
            ready(P::Project {
                input: Box::new(P::SeqScan {
                    projection: (0..columns.len()).collect(),
                    table: TableRef {
                        id: u64::from(WRITTEN_ROWS),
                        columns,
                        ..table.clone()
                    },
                    filter: None,
                }),
                exprs: returning.clone(),
            })
        });
        let updates = conflict.as_ref().is_some_and(|c| c.update.is_some());
        Ok(Program::Write(Arc::new(Write {
            kind,
            conflict,
            table: table.clone(),
            beside,
            joined: joined.is_some(),
            checked,
            options: options.to_vec(),
            // A changed row is checked again with the init values that the source computed.
            source: match recheck.is_some() || updates {
                true => Arc::new(Ready::lending(part(source))),
                false => ready(source),
            },
            recheck,
            returning,
        })))
    }
}

/// How many columns `joined` has.
fn width(joined: &Option<Box<Joined>>) -> usize {
    joined.as_ref().map_or(0, |j| j.columns.len())
}

/// `source`'s `width` columns, then `more` computed from them.
fn with(source: &P, width: usize, more: impl IntoIterator<Item = X>) -> P {
    let all = (0..width).map(X::Column).chain(more);
    super::compose_over(source.clone(), all.map(|e| (e, String::new())).collect())
}

/// `source`'s `width` columns, then the assigned values, then `check` over the row as assigned.
fn with_values(source: &P, width: usize, assignments: &[(usize, X)], check: Option<&X>) -> P {
    let values = with(source, width, assignments.iter().map(|(_, e)| e.clone()));
    let Some(mut check) = check.cloned() else {
        return values;
    };
    super::renumber(&mut check, &|i| {
        let assigned = assignments.iter().position(|(c, _)| *c == i);
        assigned.map_or(i, |at| width + at)
    });
    with(&values, width + assignments.len(), [check])
}

/// The scan of the table written: every node above it passes its rows through on the left.
fn target(p: &mut P, table: u64) -> SqlResult<&mut P> {
    while let P::Keyed { input, .. } | P::Matching { input, .. } = p {
        *p = (**input).clone();
    }
    match p {
        P::SeqScan { table: t, .. }
        | P::IndexScan { table: t, .. }
        | P::IndexProbe { table: t, .. }
        | P::PkGet { table: t, .. }
            if t.id == table =>
        {
            Ok(p)
        }
        P::Filter { input, .. } | P::Project { input, .. } => target(input, table),
        P::HashJoin { left, .. } | P::NestedLoopJoin { left, .. } => target(left, table),
        // A condition that is never true leaves no scan.
        P::Values { .. } => Ok(p),
        _ => Err(SqlError::internal("a write without a scan of its table")),
    }
}

/// Everything a scan tests of its rows: its filter and what its key or range fixes.
fn test_of(scan: &P) -> Option<X> {
    let mut all = Vec::new();
    let filter = match scan {
        P::SeqScan { filter, .. } => filter,
        P::PkGet {
            table, key, filter, ..
        } => {
            let one = |(c, v): (&usize, &X)| KeyPart::One(v.clone()).test(table, *c);
            all.extend(table.primary_key.iter().zip(key).map(one));
            filter
        }
        P::IndexProbe {
            table,
            index,
            key,
            filter,
            ..
        } => {
            for (c, part) in index.columns.iter().zip(key) {
                all.push(part.test(table, *c));
            }
            filter
        }
        P::IndexScan {
            table,
            index,
            lo,
            hi,
            not_null,
            filter,
            ..
        } => {
            all = range_tests((table, index), (lo.as_ref(), hi.as_ref()), *not_null);
            filter
        }
        _ => &None,
    };
    match filter {
        Some(X::And(v)) => all.extend(v.iter().cloned()),
        Some(e) => all.push(e.clone()),
        None => {}
    }
    match all.len() {
        0 => None,
        1 => all.pop(),
        _ => Some(X::And(all)),
    }
}

//! Binding of a whole statement.

use pg_query::protobuf::RawStmt;
use pg_query::protobuf::node::Node as N;

use super::{Binder, Bound, Names, Settings, Statement, names, ranked, slots};
use crate::catalog::Catalog;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::plan::Sizes;
use crate::types::SqlType;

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
    bind_named(catalog, settings, sql, raw, param_types).map(|(bound, _)| bound)
}

/// [`bind`], and the names of the columns by their ids.
pub(crate) fn bind_named(
    catalog: &dyn Catalog,
    settings: &Settings,
    sql: &str,
    raw: &RawStmt,
    param_types: Option<&[SqlType]>,
) -> SqlResult<(Bound, Names)> {
    match bind_marked(catalog, settings, sql, raw, param_types, false) {
        (Err(_), true) => bind_marked(catalog, settings, sql, raw, param_types, true).0,
        (bound, _) => bound,
    }
}

/// [`bind_named`], `marks` saying whether the rows that an outer join may not find have a column
/// to tell by; and whether it was missed.
fn bind_marked(
    catalog: &dyn Catalog,
    settings: &Settings,
    sql: &str,
    raw: &RawStmt,
    param_types: Option<&[SqlType]>,
    marks: bool,
) -> (SqlResult<(Bound, Names)>, bool) {
    let mut b = Binder::new(catalog, settings, sql);
    b.marks = marks;
    let bound = b.statement(raw, param_types);
    let missed = b.needs_marks;
    let bound = bound.map(|(stmt, params)| {
        let bound = Bound {
            stmt,
            params,
            next_col: b.next_col,
            sizes: Sizes::default(),
            history: None,
            views: b.views,
        };
        (bound, b.names)
    });
    (bound, missed && !marks)
}

impl Binder<'_> {
    fn statement(
        &mut self,
        raw: &RawStmt,
        param_types: Option<&[SqlType]>,
    ) -> SqlResult<(Statement, Vec<SqlType>)> {
        let b = self;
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
            N::MergeStmt(s) => b.merge(s)?,
            other => return Err(SqlError::unsupported(names::statement(other))),
        };
        let params = b.finish_params()?;
        if let Some(e) = b.pending.take() {
            return Err(e);
        }
        let mut stmt = stmt;
        let mut pinned = b.pinned.take();
        if b.ranks {
            ranked::rank(&mut stmt, (&mut b.next_col, &mut b.names), &mut pinned)?;
        }
        if !pinned.is_empty() {
            crate::plan::generic::for_each_expr(&mut stmt, &mut |e| slots::unslot(e, &pinned));
        }
        match &mut stmt {
            Statement::Select { output, .. } => output.iter_mut().for_each(|c| b.describe(c)),
            Statement::Insert { returning, .. }
            | Statement::Update { returning, .. }
            | Statement::Delete { returning, .. } => {
                returning.iter_mut().for_each(|(c, _)| b.describe(c));
            }
        }
        Ok((stmt, params))
    }
}

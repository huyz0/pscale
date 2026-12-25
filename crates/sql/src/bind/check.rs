//! What is over the row of one table: `CHECK` constraints, bound when they are defined and by every write
//! of their table, and the keys of indexes.

use pg_query::protobuf::Node;
use pg_query::protobuf::node::Node as N;

use super::slots::strip_slots;
use super::{Binder, Clause, Scope, Settings, inner, location};
use crate::catalog::{Catalog, CheckDef, ColumnDef, MemCatalog, TableDef};
use crate::error::{SqlError, SqlResult};
use crate::ir::{BoolTest, CastKind, ColId, Expr, Form, Value};
use crate::pgcat::pg;
use crate::resolve::Ctx;
use crate::types::{INT4, Oid, SqlType};

/// Binds the condition of a `CHECK` of `table`, where `sql` holds it, as `cookConstraint` does:
/// a column's id is its ordinal.
pub(crate) fn bind_check(
    catalog: &dyn Catalog,
    sql: &str,
    condition: &Node,
    table: &TableDef,
) -> SqlResult<Expr> {
    over_row(catalog, sql, table, |b, ids| b.check(condition, table, ids))
}

/// Binds an expression that is the key of an index on `table`, where `sql` holds it, as
/// `transformIndexStmt` does: a column's id is its ordinal.
pub(crate) fn bind_key(sql: &str, key: &Node, table: &TableDef) -> SqlResult<Expr> {
    over_row(&MemCatalog::new(), sql, table, |b, ids| {
        b.of_row(Clause::Key, table, ids, |b| b.expr(key))
    })
}

fn over_row(
    catalog: &dyn Catalog,
    sql: &str,
    table: &TableDef,
    bind: impl FnOnce(&mut Binder<'_>, &[ColId]) -> SqlResult<Expr>,
) -> SqlResult<Expr> {
    let settings = Settings::default();
    let mut b = Binder::new(catalog, &settings, sql);
    let columns = table.columns.iter();
    let ids: Vec<ColId> = columns.map(|c| b.new_col(&table.name, &c.name)).collect();
    let e = bind(&mut b, &ids)?;
    if b.ranks {
        // What a text gets depends on all the others.
        return Err(SqlError::unsupported("<@> in a constraint or an index"));
    }
    b.pending.map_or(Ok(e), Err)
}

/// Binds `e`, where `sql` holds it, as what a column of `table` gets that is given the type `to`: none if
/// that is not to be had by an assignment. Without `to` it is only read.
pub(crate) fn bind_transform(
    sql: &str,
    e: &Node,
    table: &TableDef,
    to: Option<SqlType>,
) -> SqlResult<Option<Expr>> {
    let (catalog, settings) = (MemCatalog::new(), Settings::default());
    let mut b = Binder::new(&catalog, &settings, sql);
    let columns = table.columns.iter();
    let ids: Vec<ColId> = columns.map(|c| b.new_col(&table.name, &c.name)).collect();
    b.clause = Clause::Transform;
    b.scopes.push(Scope {
        items: vec![Binder::table_item(table, &ids, &table.name, true)],
        ..Scope::default()
    });
    let bound = b.expr(e)?;
    let bound = match to {
        Some(ty) => b.coerce(bound, ty, Ctx::Assignment, -1)?,
        None => Some(bound),
    };
    if b.ranks {
        return Err(SqlError::unsupported("<@> in a transform expression"));
    }
    b.pending.map_or(Ok(bound), Err)
}

/// The columns of `table` that `check`, one of its own, reads, in the order that it names them.
pub fn check_columns(table: &TableDef, check: &CheckDef) -> SqlResult<Vec<usize>> {
    let condition = stored(&check.expr, &check.name)?;
    let e = bind_check(&MemCatalog::new(), "", &condition, table)?;
    let mut found = Vec::new();
    e.visit(&mut |e| {
        if let Expr::Col { id, .. } = e
            && !found.contains(&(*id as usize))
        {
            found.push(*id as usize);
        }
    });
    Ok(found)
}

/// The expression that `text`, kept in the catalog, is.
pub(crate) fn stored(text: &str, of: &str) -> SqlResult<Node> {
    let bad = |e: &str| SqlError::internal(&format!("bad expression of {of}: {e}"));
    let parsed = crate::ffi::parse(&format!("SELECT {text}"), true).map_err(|e| bad(&e.message))?;
    let select = parsed.stmts.first().and_then(|s| s.stmt.as_deref());
    let target = match select.and_then(inner) {
        Some(N::SelectStmt(s)) => s.target_list.first().and_then(inner),
        _ => None,
    };
    match target {
        Some(N::ResTarget(r)) => r.val.as_deref().cloned().ok_or_else(|| bad("none")),
        _ => Err(bad("no expression")),
    }
}

/// Whether the operator only compares two values: a pattern may turn out not to be one.
fn compares(oid: Oid) -> bool {
    let at = pg().op_by_oid.get(&oid);
    at.is_some_and(|at| {
        matches!(
            pg().operators[*at].name,
            "=" | "<>" | "<" | "<=" | ">" | ">="
        )
    })
}

/// Whether computing `e` may fail for some row.
fn may_fail(e: &Expr) -> bool {
    let mut may = false;
    e.visit(&mut |e| {
        may |= match e {
            Expr::Op { oid, .. } => !compares(*oid),
            // One of a constant is computed when the write is planned.
            Expr::Cast { arg, kind, .. } => {
                *kind != CastKind::Relabel && !matches!(**arg, Expr::Const { .. })
            }
            Expr::Col { .. }
            | Expr::Const { .. }
            | Expr::And(_)
            | Expr::Or(_)
            | Expr::Not(_)
            | Expr::IsNull { .. }
            | Expr::BoolTest { .. }
            | Expr::Case { .. }
            | Expr::Coalesce { .. }
            | Expr::InList { .. } => false,
            _ => true,
        }
    });
    may
}

impl Binder<'_> {
    /// A condition over a row of `table` alone, whose columns are `ids`.
    fn check(&mut self, condition: &Node, table: &TableDef, ids: &[ColId]) -> SqlResult<Expr> {
        self.of_row(Clause::Check, table, ids, |b| {
            let e = b.expr(condition)?;
            b.coerce_boolean(e, "CHECK", location(condition))
        })
    }

    /// Calls `bind` where only a row of `table`, whose columns are `ids`, is there to be named.
    fn of_row(
        &mut self,
        clause: Clause,
        table: &TableDef,
        ids: &[ColId],
        bind: impl FnOnce(&mut Self) -> SqlResult<Expr>,
    ) -> SqlResult<Expr> {
        let clause = std::mem::replace(&mut self.clause, clause);
        let outer = std::mem::take(&mut self.scopes);
        self.scopes.push(Scope {
            items: vec![Self::table_item(table, ids, &table.name, true)],
            ..Scope::default()
        });
        let e = bind(self);
        self.scopes = outer;
        self.clause = clause;
        e
    }

    /// Which `CHECK` of `table` a new row with the columns `row` is the first to break, by its
    /// place among them, or null: `ExecRelCheck`. None if there are none.
    /// It may be one that the views it is written through do not have too: which of their `options` it
    /// fails is then told below zero.
    pub(crate) fn checks(
        &mut self,
        table: &TableDef,
        row: &[ColId],
        options: Vec<Expr>,
    ) -> SqlResult<Option<Expr>> {
        if table.checks.is_empty() && options.is_empty() {
            return Ok(None);
        }
        let ty = SqlType::new(INT4);
        let constant = |value| Expr::Const {
            value,
            ty,
            slot: None,
        };
        let mut whens = Vec::with_capacity(table.checks.len() + 1);
        for (c, i) in table.checks.iter().zip(0..) {
            let node = stored(&c.expr, &c.name)?;
            // Literals and places of errors are the catalog's text's, not the statement's.
            let sql = std::mem::take(&mut self.sql);
            let e = self.check(&node, table, row);
            self.sql = sql;
            let mut e = e?;
            strip_slots(&mut e);
            let broken = Expr::BoolTest {
                arg: Box::new(e),
                test: BoolTest::IsFalse,
            };
            whens.push((broken, constant(Value::Int(i))));
        }
        for (e, i) in options.into_iter().zip(1..) {
            let fails = Expr::BoolTest {
                arg: Box::new(e),
                test: BoolTest::IsNotTrue,
            };
            whens.push((fails, constant(Value::Int(-i))));
        }
        // A null where none may be is told before any condition is computed.
        if whens.iter().any(|(e, _)| may_fail(e)) {
            let is_null = |(c, id): (&ColumnDef, &ColId)| {
                (c.not_null && !c.is_hidden()).then(|| Expr::IsNull {
                    arg: Box::new(Expr::Col { id: *id, ty: c.ty }),
                    negated: false,
                })
            };
            let mut nulls: Vec<Expr> = { table.columns.iter().zip(row) }
                .filter_map(is_null)
                .collect();
            let any = match nulls.len() {
                0 => None,
                1 => nulls.pop(),
                _ => Some(Expr::Or(nulls)),
            };
            whens.splice(0..0, any.map(|e| (e, constant(Value::Null))));
        }
        Ok(Some(Expr::Case {
            operand: None,
            whens,
            otherwise: None,
            ty,
            form: Form::Plain,
        }))
    }
}

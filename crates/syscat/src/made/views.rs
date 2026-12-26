//! Views and their columns.

use std::sync::Arc;

use pscale_exec::Result;
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::{ColumnDef, ViewColumn, ViewOptions};

use super::relations::To;
use super::{Of, Wanted, char, list, text, xid};
use crate::objects::OWNER;

use Datum::{Bool, Int2, Int4, Null, Oid};

/// `reloptions`.
fn options(of: ViewOptions) -> Result<Datum> {
    let all = [
        ("security_barrier", of.barrier),
        ("security_invoker", of.invoker),
    ];
    let flags = all
        .into_iter()
        .filter_map(|(name, value)| Some(format!("{name}={}", value?)));
    let check = of.check.map(|o| format!("check_option={}", o.name()));
    let given: Vec<_> = flags.chain(check).map(|o| text(&o)).collect();
    match given.is_empty() {
        true => Ok(Null),
        false => list(TypeKind::Text, given),
    }
}

/// A view's column as one of a table.
pub(super) fn column(c: &ViewColumn) -> ColumnDef {
    ColumnDef {
        name: Arc::clone(&c.name),
        ty: c.ty,
        not_null: false,
        default: c.default.clone(),
        identity: None,
        old_nulls: false,
        stats: None,
    }
}

/// Added to the number of a view, the number of its rule. No other object has it, for not all who ask
/// `pg_depend` of a rule's number say whose it is.
const RULE: u32 = 1 << 31;

/// The number of the rule of view `id`.
pub(super) fn rule(id: u32) -> u32 {
    id | RULE
}

/// The view that `rule` is the rule of, if it is one of the database's own.
pub(crate) fn view_of(rule: u32) -> Option<u32> {
    (rule & RULE != 0).then_some(rule & !RULE)
}

/// `pg_rewrite`: the rule of each, and of each materialized one.
pub(super) fn rules(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for v in of.catalog.queries().filter(|v| wanted.has(rule(v.id))) {
        // The trees are not Postgres's, and are not shown.
        let tree = || text("<>");
        to(&[
            Oid(rule(v.id)),
            text("_RETURN"),
            Oid(v.id),
            char(b'1'),
            char(b'O'),
            Bool(true),
            tree(),
            tree(),
        ])?;
    }
    Ok(())
}

pub(super) fn classes(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for v in wanted.views(of.catalog) {
        to(&[
            Oid(v.id),
            text(&v.name),
            Oid(of.schema(&v.schema).unwrap_or_default()),
            Oid(v.id),
            Oid(0),
            Oid(OWNER),
            Oid(0),
            // It has no storage.
            Oid(0),
            Oid(0),
            Int4(0),
            Datum::Float4(-1.0),
            Int4(0),
            Oid(0),
            Bool(false),
            Bool(false),
            char(b'p'),
            char(b'v'),
            Int2(v.columns.len() as i16),
            Int2(0),
            // The one that says what it stands for.
            Bool(true),
            Bool(false),
            Bool(false),
            Bool(false),
            Bool(false),
            Bool(true),
            char(b'n'),
            Bool(false),
            Oid(0),
            xid(0),
            xid(0),
            Null,
            options(v.options)?,
            Null,
        ])?;
    }
    Ok(())
}

//! A column's `DEFAULT` and a `CHECK` as the catalog keeps them: text that means the same in
//! every session.

use std::collections::BTreeSet;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    ColumnDef as PgColumn, ConstrType, Node, ParseResult, RawStmt, ResTarget, SelectStmt, TypeName,
    a_const,
};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::to_text;

use crate::bind::{bind_check, bind_default, inner, stored, string};
use crate::catalog::{CheckDef, ColumnDef, MemCatalog, TableDef};
use crate::error::{SqlError, SqlResult};
use crate::ir::{Expr, Value};
use crate::plan::literals;
use crate::types::{
    BOOL, DATE, INTERVAL, TIME, TIMESTAMP, TIMESTAMPTZ, TIMETZ, element_type, names_objects,
};

/// `PG_VERSION_NUM` of the vendored grammar, which its printer checks.
const PG_VERSION: i32 = 170_007;

/// `cookDefault`: checks `default`, which `sql` holds, for `column` and returns its text, to be
/// parsed again whenever it is used. Postgres reads its strings as their types here, so a date
/// or a time is rewritten as `env` reads it, in the one form every `DateStyle` reads alike, and
/// the name of an object as its number. A plain null is no default at all, unless it is cut to the
/// length that a type gives (`AddRelationNewConstraints`).
pub(super) fn default_text(
    sql: &str,
    default: &Node,
    column: &ColumnDef,
    env: &Env<'_>,
) -> SqlResult<Option<String>> {
    let bound = bind_default(sql, default, column)?;
    // As written, or cast to the column's type.
    let given = match &bound {
        Expr::Cast { arg, ty, .. } if ty.typmod < 0 => arg,
        e => e,
    };
    let is_null = matches!(
        given,
        Expr::Const {
            value: Value::Null,
            ..
        }
    );
    if is_null && column.ty.typmod < 0 {
        return Ok(None);
    }
    stored_text(sql, default.clone(), bound, "DEFAULT", env).map(Some)
}

/// `cookConstraint`: checks the condition of a `CHECK` of `table`, which `sql` holds; returns its
/// text likewise, and the columns it reads by ordinal.
pub(super) fn check_text(
    sql: &str,
    condition: &Node,
    table: &TableDef,
    env: &Env<'_>,
) -> SqlResult<(String, BTreeSet<usize>)> {
    let bound = bind_check(&MemCatalog::new(), sql, condition, table)?;
    let mut reads = Vec::new();
    bound.columns(&mut reads);
    let reads = reads.into_iter().map(|id| id as usize).collect();
    let mut tree = condition.clone();
    if !each_node(&mut tree, &mut unqualified) {
        return Err(SqlError::unsupported("this CHECK expression"));
    }
    Ok((stored_text(sql, tree, bound, "CHECK", env)?, reads))
}

/// The text likewise of `e`, which `sql` holds and is `bound`: what a column whose type changes gets.
pub(super) fn transform_text(sql: &str, e: &Node, bound: Expr, env: &Env<'_>) -> SqlResult<String> {
    let mut tree = e.clone();
    if !each_node(&mut tree, &mut unqualified) {
        return Err(SqlError::unsupported("this USING expression"));
    }
    stored_text(sql, tree, bound, "USING", env)
}

/// The columns that `check` of `table`, as the catalog keeps it, reads, by ordinal.
pub fn check_reads(check: &CheckDef, table: &TableDef) -> SqlResult<BTreeSet<usize>> {
    let condition = stored(&check.expr, &check.name)?;
    let mut reads = Vec::new();
    bind_check(&MemCatalog::new(), "", &condition, table)?.columns(&mut reads);
    Ok(reads.into_iter().map(|id| id as usize).collect())
}

/// The condition of `check` with the column `from` called `to`.
pub fn renamed(check: &CheckDef, from: &str, to: &str) -> SqlResult<String> {
    let mut tree = stored(&check.expr, &check.name)?;
    each_node(&mut tree, &mut |n| {
        if let N::ColumnRef(c) = n
            && let [
                Node {
                    node: Some(N::String(s)),
                },
            ] = &mut c.fields[..]
            && s.sval == from
        {
            s.sval = to.into();
        }
    });
    expr_text(tree, "CHECK")
}

/// Leaves a column of the one table there is its own name alone.
fn unqualified(e: &mut N) {
    if let N::ColumnRef(c) = e
        && let Some(last) = c.fields.pop()
    {
        c.fields = vec![last];
    }
}

/// The text of `tree`, an expression of `sql` that is `bound`, of a definition's clause `what`.
fn stored_text(
    sql: &str,
    tree: Node,
    mut bound: Expr,
    what: &str,
    env: &Env<'_>,
) -> SqlResult<String> {
    let mut tree = tree;
    let slots = literals(&mut bound);
    for slot in &slots {
        let Value::Str(written) = &slot.value else {
            continue;
        };
        // The printer writes a boolean's `'t'` as `true`, which is no longer the same tree.
        let whole = match &**written {
            "t" => "true",
            "f" => "false",
            _ => "",
        };
        if slot.ty.oid == BOOL && !whole.is_empty() {
            replace(&mut tree, i32::try_from(slot.loc).unwrap_or(-1), whole);
        }
        let value = slot.read(&slot.value, env, sql, slot.loc)?;
        let is_time = matches!(
            element_type(slot.ty.oid).unwrap_or(slot.ty.oid),
            DATE | TIME | TIMETZ | TIMESTAMP | TIMESTAMPTZ | INTERVAL
        );
        // What an object is called now it may not be later, or on another `search_path`: with no
        // names given, it is written as its number.
        if is_time || names_objects(slot.ty.oid) {
            let refused = || {
                let kind = if is_time { "a date" } else { "a name" };
                SqlError::unsupported(&format!("{kind} in this {what} expression"))
            };
            // Read as two types, as BETWEEN and IN may, one text cannot stand for both values.
            if slots.iter().filter(|s| s.loc == slot.loc).count() > 1 {
                return Err(refused());
            }
            let mut text = String::new();
            to_text(&value, <&Style>::default(), &mut text);
            if !replace(&mut tree, i32::try_from(slot.loc).unwrap_or(-1), &text) {
                return Err(refused());
            }
        }
    }
    expr_text(tree, what)
}

/// The default that a column is given.
pub(super) fn written(column: &PgColumn) -> Option<&Node> {
    let mut all = column.constraints.iter().filter_map(|c| match inner(c) {
        Some(N::Constraint(k)) => Some(k),
        _ => None,
    });
    let given = all.find(|k| k.contype == ConstrType::ConstrDefault as i32)?;
    given.raw_expr.as_deref()
}

/// Whether it is the type of an object's name.
pub(super) fn is_name(t: Option<&TypeName>) -> bool {
    let mut names = t.iter().flat_map(|t| &t.names).filter_map(string);
    names.any(|n| n.starts_with("reg"))
}

/// Whether reading an expression may look for an object by its name: a cast to the type of one
/// stands in it, or a function has arguments, which may take one or give one that a literal
/// beside it is read as.
pub(super) fn may_name_objects(e: &Node) -> bool {
    let mut found = false;
    let known = each_node(&mut e.clone(), &mut |n| {
        found |= match n {
            N::TypeCast(c) => is_name(c.type_name.as_ref()),
            N::FuncCall(f) => !f.args.is_empty(),
            _ => false,
        }
    });
    found || !known
}

/// Puts `text` in place of the string at `loc`; false if no expression known here holds it.
fn replace(e: &mut Node, loc: i32, text: &str) -> bool {
    let mut found = false;
    each_node(e, &mut |n| {
        if let N::AConst(c) = n
            && let Some(a_const::Val::Sval(s)) = &mut c.val
            && c.location == loc
        {
            s.sval = text.into();
            found = true;
        }
    });
    found
}

/// Calls `f` on every node of an expression; false if it holds one of a kind not known here,
/// whose own nodes are passed over.
fn each_node(e: &mut Node, f: &mut dyn FnMut(&mut N)) -> bool {
    let Some(n) = &mut e.node else {
        return true;
    };
    f(n);
    let mut inside: Vec<&mut Node> = Vec::new();
    match n {
        N::AConst(_) | N::ColumnRef(_) | N::ParamRef(_) | N::SqlvalueFunction(_) => {}
        N::TypeCast(c) => inside.extend(c.arg.as_deref_mut()),
        N::CollateClause(c) => inside.extend(c.arg.as_deref_mut()),
        N::NamedArgExpr(c) => inside.extend(c.arg.as_deref_mut()),
        N::AExpr(x) => inside.extend(x.lexpr.iter_mut().chain(&mut x.rexpr).map(|e| &mut **e)),
        N::NullTest(t) => inside.extend(t.arg.as_deref_mut()),
        N::BooleanTest(t) => inside.extend(t.arg.as_deref_mut()),
        N::List(l) => inside.extend(&mut l.items),
        N::BoolExpr(x) => inside.extend(&mut x.args),
        N::FuncCall(x) => inside.extend(&mut x.args),
        N::CoalesceExpr(x) => inside.extend(&mut x.args),
        N::MinMaxExpr(x) => inside.extend(&mut x.args),
        N::AArrayExpr(x) => inside.extend(&mut x.elements),
        N::AIndirection(x) => {
            inside.extend(x.arg.as_deref_mut().into_iter().chain(&mut x.indirection))
        }
        N::AIndices(x) => inside.extend(x.lidx.iter_mut().chain(&mut x.uidx).map(|e| &mut **e)),
        N::CaseExpr(x) => {
            inside.extend(x.arg.as_deref_mut());
            inside.extend(&mut x.args);
            inside.extend(x.defresult.as_deref_mut());
        }
        N::CaseWhen(x) => inside.extend(x.expr.iter_mut().chain(&mut x.result).map(|e| &mut **e)),
        _ => return false,
    }
    let mut known = true;
    for e in inside {
        known &= each_node(e, f);
    }
    known
}

/// An expression's text, to be parsed again whenever it is used.
fn expr_text(e: Node, what: &str) -> SqlResult<String> {
    const SELECT: &str = "SELECT ";
    let target = ResTarget {
        val: Some(Box::new(e)),
        ..ResTarget::default()
    };
    let select = SelectStmt {
        target_list: vec![node(N::ResTarget(Box::new(target)))],
        limit_option: 1,
        op: 1, // SETOP_NONE
        ..SelectStmt::default()
    };
    let tree = ParseResult {
        version: PG_VERSION,
        stmts: vec![RawStmt {
            stmt: Some(Box::new(node(N::SelectStmt(Box::new(select))))),
            ..RawStmt::default()
        }],
    };
    let text = pg_query::deparse(&tree)
        .map_err(|e| SqlError::internal(&format!("a {what} that does not print: {e}")))?;
    // The printer leaves out parentheses that some expressions need, as around a CASE that is
    // subscripted or an AND that is tested for null.
    let same = |read: pg_query::ParseResult| shape(&read.protobuf) == shape(&tree);
    match text.strip_prefix(SELECT) {
        Some(t) if pg_query::parse(&text).is_ok_and(same) => Ok(t.to_string()),
        _ => Err(SqlError::unsupported(&format!("this {what} expression"))),
    }
}

/// The statements of `tree` with no trace of where in a text they are.
fn shape(tree: &ParseResult) -> String {
    let select = tree.stmts.first().and_then(|s| s.stmt.as_ref());
    let all = format!("{select:?}");
    let mut parts = all.split("location: ");
    let mut out = parts.next().unwrap_or_default().to_string();
    for p in parts {
        out.push_str(p.trim_start_matches(|c: char| c == '-' || c.is_ascii_digit()));
    }
    out
}

fn node(n: N) -> Node {
    Node { node: Some(n) }
}

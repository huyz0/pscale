//! A column's `DEFAULT` as the catalog keeps it: text that means the same in every session.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    ColumnDef as PgColumn, ConstrType, Node, ParseResult, RawStmt, ResTarget, SelectStmt, TypeName,
    a_const,
};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::to_text;

use crate::bind::{bind_default, inner, string};
use crate::catalog::ColumnDef;
use crate::error::{SqlError, SqlResult};
use crate::ir::Value;
use crate::plan::literals;
use crate::types::{
    BOOL, DATE, INTERVAL, TIME, TIMESTAMP, TIMESTAMPTZ, TIMETZ, element_type, names_objects,
};

/// `PG_VERSION_NUM` of the vendored grammar, which its printer checks.
const PG_VERSION: i32 = 170_007;

/// `cookDefault`: checks `default`, which `sql` holds, for `column` and returns its text, to be
/// parsed again whenever it is used. Postgres reads its strings as their types here, so a date
/// or a time is rewritten as `env` reads it, in the one form every `DateStyle` reads alike, and
/// the name of an object as its number.
pub(super) fn default_text(
    sql: &str,
    default: &Node,
    column: &ColumnDef,
    env: &Env<'_>,
) -> SqlResult<String> {
    let mut bound = bind_default(sql, default, column)?;
    let mut fixed = None;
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
            let tree = fixed.get_or_insert_with(|| default.clone());
            replace(tree, i32::try_from(slot.loc).unwrap_or(-1), whole);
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
                let what = if is_time { "a date" } else { "a name" };
                SqlError::unsupported(&format!("{what} in this DEFAULT expression"))
            };
            // Read as two types, as BETWEEN and IN may, one text cannot stand for both values.
            if slots.iter().filter(|s| s.loc == slot.loc).count() > 1 {
                return Err(refused());
            }
            let mut text = String::new();
            to_text(&value, <&Style>::default(), &mut text);
            let tree = fixed.get_or_insert_with(|| default.clone());
            if !replace(tree, i32::try_from(slot.loc).unwrap_or(-1), &text) {
                return Err(refused());
            }
        }
    }
    expr_text(fixed.unwrap_or_else(|| default.clone()))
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

/// Whether reading the column's default may look for an object by its name: the type is one of
/// such names, a cast to one stands in it, or a function has
/// arguments, which may take one or give one that a literal beside it is read as.
pub(super) fn may_name_objects(column: &PgColumn) -> bool {
    let is_name = |t: Option<&TypeName>| {
        let mut names = t.iter().flat_map(|t| &t.names).filter_map(string);
        names.any(|n| n.starts_with("reg"))
    };
    written(column).is_some_and(|e| {
        is_name(column.type_name.as_ref())
            || visit(&mut e.clone(), &mut |e| match &e.node {
                Some(N::TypeCast(c)) => is_name(c.type_name.as_ref()),
                Some(N::FuncCall(f)) => !f.args.is_empty(),
                _ => false,
            })
    })
}

/// Puts `text` in place of the string at `loc`; false if no expression known here holds it.
fn replace(e: &mut Node, loc: i32, text: &str) -> bool {
    visit(e, &mut |e| match &mut e.node {
        Some(N::AConst(c)) => match &mut c.val {
            Some(a_const::Val::Sval(s)) if c.location == loc => {
                s.sval = text.into();
                true
            }
            _ => false,
        },
        _ => false,
    })
}

/// Calls `f` on `e` and then on the expressions in it, until it gives true.
fn visit(e: &mut Node, f: &mut impl FnMut(&mut Node) -> bool) -> bool {
    if f(e) {
        return true;
    }
    fn all(es: &mut [Node], f: &mut impl FnMut(&mut Node) -> bool) -> bool {
        es.iter_mut().any(|e| visit(e, f))
    }
    fn one(e: &mut Option<Box<Node>>, f: &mut impl FnMut(&mut Node) -> bool) -> bool {
        e.as_mut().is_some_and(|e| visit(e, f))
    }
    match &mut e.node {
        Some(N::TypeCast(c)) => one(&mut c.arg, f),
        Some(N::AExpr(x)) => one(&mut x.lexpr, f) || one(&mut x.rexpr, f),
        Some(N::NullTest(t)) => one(&mut t.arg, f),
        Some(N::BooleanTest(t)) => one(&mut t.arg, f),
        Some(N::List(l)) => all(&mut l.items, f),
        Some(N::BoolExpr(x)) => all(&mut x.args, f),
        Some(N::FuncCall(x)) => all(&mut x.args, f),
        Some(N::CoalesceExpr(x)) => all(&mut x.args, f),
        Some(N::MinMaxExpr(x)) => all(&mut x.args, f),
        Some(N::AArrayExpr(x)) => all(&mut x.elements, f),
        Some(N::AIndirection(x)) => one(&mut x.arg, f) || all(&mut x.indirection, f),
        Some(N::AIndices(x)) => one(&mut x.lidx, f) || one(&mut x.uidx, f),
        Some(N::CaseExpr(x)) => {
            one(&mut x.arg, f) || all(&mut x.args, f) || one(&mut x.defresult, f)
        }
        Some(N::CaseWhen(x)) => one(&mut x.expr, f) || one(&mut x.result, f),
        _ => false,
    }
}

/// An expression's text, to be parsed again whenever it is used.
fn expr_text(e: Node) -> SqlResult<String> {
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
        .map_err(|e| SqlError::internal(&format!("a default that does not print: {e}")))?;
    // The printer leaves out parentheses that some expressions need, as around a CASE that is
    // subscripted or an AND that is tested for null.
    let same = |read: pg_query::ParseResult| shape(&read.protobuf) == shape(&tree);
    match text.strip_prefix(SELECT) {
        Some(t) if pg_query::parse(&text).is_ok_and(same) => Ok(t.to_string()),
        _ => Err(SqlError::unsupported("this DEFAULT expression")),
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

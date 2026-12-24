//! A column's `DEFAULT` as the catalog keeps it: text that means the same in every session.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{Node, ParseResult, RawStmt, ResTarget, SelectStmt, a_const};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::to_text;

use crate::bind::bind_default;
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

/// Puts `text` in place of the string at `loc`; false if no expression known here holds it.
fn replace(e: &mut Node, loc: i32, text: &str) -> bool {
    let all = |es: &mut [Node]| es.iter_mut().any(|e| replace(e, loc, text));
    let one = |e: &mut Option<Box<Node>>| e.as_mut().is_some_and(|e| replace(e, loc, text));
    match &mut e.node {
        Some(N::AConst(c)) => match &mut c.val {
            Some(a_const::Val::Sval(s)) if c.location == loc => {
                s.sval = text.into();
                true
            }
            _ => false,
        },
        Some(N::TypeCast(c)) => one(&mut c.arg),
        Some(N::AExpr(x)) => one(&mut x.lexpr) || one(&mut x.rexpr),
        Some(N::NullTest(t)) => one(&mut t.arg),
        Some(N::BooleanTest(t)) => one(&mut t.arg),
        Some(N::List(l)) => all(&mut l.items),
        Some(N::BoolExpr(x)) => all(&mut x.args),
        Some(N::FuncCall(x)) => all(&mut x.args),
        Some(N::CoalesceExpr(x)) => all(&mut x.args),
        Some(N::MinMaxExpr(x)) => all(&mut x.args),
        Some(N::AArrayExpr(x)) => all(&mut x.elements),
        Some(N::AIndirection(x)) => one(&mut x.arg) || all(&mut x.indirection),
        Some(N::AIndices(x)) => one(&mut x.lidx) || one(&mut x.uidx),
        Some(N::CaseExpr(x)) => one(&mut x.arg) || all(&mut x.args) || one(&mut x.defresult),
        Some(N::CaseWhen(x)) => one(&mut x.expr) || one(&mut x.result),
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

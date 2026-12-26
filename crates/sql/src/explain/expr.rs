//! Expressions of a plan as `EXPLAIN` prints them (`deparse_expression` in `ruleutils.c`).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write;

use pscale_exec::arrays::{ArrayOp, Bounds, Test};
use pscale_exec::expr::{AggExpr, AggFunc, BinaryOp, Expr as X, Func, UnaryOp};
use pscale_exec::func::quote_ident;
use pscale_exec::plan::{InitValue, SetCall, SortKey};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::ops::output;
use pscale_exec::sets::SetFunc;
use pscale_exec::types::{Datum, SqlType, TypeKind};

use crate::bind::ranked::SCORE;
use crate::pgcat::pg;
use crate::plan::operator::{function_of, op_name};

/// A column that a node gives its reader.
#[derive(Clone, Debug)]
pub(super) struct Out {
    /// What it is, its columns by their names alone, and with their tables'.
    pub plain: String,
    pub full: String,
    /// Whether it is a table's column.
    pub is_column: bool,
}

impl Out {
    pub(super) fn column(rel: &str, name: &str) -> Out {
        let name = quote_ident(name);
        Out {
            full: match rel {
                "" => name.clone(),
                rel => format!("{}.{name}", quote_ident(rel)),
            },
            plain: name,
            is_column: true,
        }
    }
}

/// What expressions are printed with.
#[derive(Clone, Copy)]
pub(super) struct Printer<'a> {
    /// The columns they read.
    pub from: &'a [Out],
    /// The query's init values, those of subqueries by their numbers.
    pub init: &'a [InitValue],
    /// The values of its parameters, if they are shown.
    pub params: &'a [Datum],
    /// What subqueries read of the rows around them.
    pub slots: &'a RefCell<BTreeMap<usize, String>>,
    pub style: &'a Style,
    /// Columns with their tables' names.
    pub full: bool,
    /// They are of the node that computes `from` itself.
    pub own: bool,
}

/// `quote_literal` of a string constant.
fn quoted(text: &str, out: &mut String) {
    out.push('\'');
    for c in text.chars() {
        if c == '\'' {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
}

fn cast_to(ty: SqlType, out: &mut String) {
    let _ = write!(out, "::{ty}");
}

/// `get_const_expr`.
pub(super) fn constant(value: &Datum, ty: SqlType, style: &Style, out: &mut String) {
    let mut text = String::new();
    match value {
        Datum::Null => {
            out.push_str("NULL");
            return cast_to(ty, out);
        }
        Datum::Bool(b) => return out.push_str(if *b { "true" } else { "false" }),
        v => output(v, style, &mut text),
    }
    let bare = match ty.kind {
        TypeKind::Int4 => !text.starts_with('-'),
        // Postgres compares it with an `integer`, which this one mostly was in the statement.
        TypeKind::Int8 => text.parse::<i32>().is_ok_and(|n| n >= 0),
        TypeKind::Numeric => {
            text.starts_with(|c: char| c.is_ascii_digit())
                && text.contains(['.', 'e', 'E'])
                && ty.typmod < 0
        }
        _ => false,
    };
    if bare {
        return out.push_str(&text);
    }
    quoted(&text, out);
    cast_to(ty, out);
}

fn symbol(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Eq => "=",
        BinaryOp::Ne => "<>",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::IsDistinctFrom | BinaryOp::IsNotDistinctFrom => "IS DISTINCT FROM",
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::Concat => "||",
        BinaryOp::Like => "~~",
        BinaryOp::NotLike => "!~~",
        BinaryOp::ILike => "~~*",
        BinaryOp::NotILike => "!~~*",
        _ => "?",
    }
}

/// The name that a set's function is called by.
fn set_name(f: SetFunc) -> &'static str {
    let is = |oid: u32| SetFunc::by_oid(oid) == Some(f);
    let found = pg().procs.iter().find(|p| p.retset && is(p.oid));
    found.map_or("row", |p| p.name)
}

impl Printer<'_> {
    pub(super) fn show(&self, e: &X) -> String {
        let mut out = String::new();
        self.expr(e, &mut out);
        out
    }

    /// Conditions that all hold.
    pub(super) fn all(&self, es: &[X]) -> String {
        match es {
            [one] => self.show(one),
            all => self.show(&X::And(all.to_vec())),
        }
    }

    fn column(&self, i: usize, out: &mut String) {
        let Some(c) = self.from.get(i) else {
            return out.push('?');
        };
        let text = if self.full { &c.full } else { &c.plain };
        if c.is_column || self.own {
            out.push_str(text);
        } else {
            let _ = write!(out, "({text})");
        }
    }

    fn list(&self, es: &[X], out: &mut String) {
        for (i, e) in es.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            self.expr(e, out);
        }
    }

    fn joined(&self, es: &[X], word: &str, out: &mut String) {
        out.push('(');
        for (i, e) in es.iter().enumerate() {
            if i > 0 {
                out.push_str(word);
            }
            self.expr(e, out);
        }
        out.push(')');
    }

    fn call(&self, name: &str, args: &[X], out: &mut String) {
        out.push_str(name);
        out.push('(');
        self.list(args, out);
        out.push(')');
    }

    /// An operator that is a function to the executor, or the function.
    fn func(&self, f: Func, args: &[X], out: &mut String) {
        let is = |row: &&crate::pgcat::OpRow| {
            let operands = if row.kind == b'l' { 1 } else { 2 };
            operands == args.len() && row.proc == f.oid() && function_of(row) == Some(f)
        };
        match (pg().operators.iter().find(is), args) {
            (Some(op), [a]) => {
                let _ = write!(out, "({} ", op.name);
                self.expr(a, out);
                out.push(')');
            }
            (Some(op), [_, _]) => self.joined(args, &format!(" {} ", op.name), out),
            (
                _,
                [
                    X::Literal {
                        value: Datum::Text(field),
                        ..
                    },
                    of,
                ],
            ) if f.name() == "extract" => {
                let _ = write!(out, "EXTRACT({field} FROM ");
                self.expr(of, out);
                out.push(')');
            }
            // What the executor compares two types of time as, which Postgres has operators for.
            (_, [a]) if f.name() == "comparable" => self.expr(a, out),
            _ => self.call(f.name(), args, out),
        }
    }

    fn cast(&self, e: &X, arg: &X, to: SqlType, out: &mut String) {
        if matches!(arg, X::Literal { ty, .. } if ty.kind == to.kind) {
            return self.expr(arg, out);
        }
        if let X::Literal {
            value: Datum::Text(s),
            ..
        } = arg
        {
            // It is read as the settings say when it runs. Postgres has read it already.
            let env = Env {
                style: self.style,
                ..Env::default()
            };
            return match eval_row(e, &[], &env) {
                Ok(v) => constant(&v, to, self.style, out),
                Err(_) => {
                    quoted(s, out);
                    cast_to(to, out);
                }
            };
        }
        // Two steps of one cast: to the type, and to its length.
        let arg = match arg {
            X::Cast { arg, to: whole } if whole.kind == to.kind && whole.typmod < 0 => arg,
            arg => arg,
        };
        out.push('(');
        self.expr(arg, out);
        out.push(')');
        cast_to(to, out);
    }

    fn unary(&self, op: UnaryOp, arg: &X, out: &mut String) {
        let (before, after) = match op {
            UnaryOp::Not => ("NOT ", ""),
            UnaryOp::Neg => ("- ", ""),
            UnaryOp::IsNull => ("", " IS NULL"),
            UnaryOp::IsNotNull => ("", " IS NOT NULL"),
            UnaryOp::IsTrue => ("", " IS TRUE"),
            UnaryOp::IsNotTrue => ("", " IS NOT TRUE"),
            UnaryOp::IsFalse => ("", " IS FALSE"),
            UnaryOp::IsNotFalse => ("", " IS NOT FALSE"),
            _ => ("? ", ""),
        };
        let _ = write!(out, "({before}");
        self.expr(arg, out);
        let _ = write!(out, "{after})");
    }

    fn slice(&self, bounds: &[Bounds], args: &[X], out: &mut String) {
        let mut args = args.iter();
        for b in bounds {
            out.push('[');
            if let Some(e) = b.lower.then(|| args.next()).flatten() {
                self.expr(e, out);
            }
            out.push(':');
            if let Some(e) = b.upper.then(|| args.next()).flatten() {
                self.expr(e, out);
            }
            out.push(']');
        }
    }

    fn array(&self, op: &ArrayOp, args: &[X], ty: SqlType, out: &mut String) {
        match (op, args) {
            (ArrayOp::Build { .. }, []) => {
                out.push_str("ARRAY[]");
                cast_to(ty, out);
            }
            (ArrayOp::Build { .. }, _) => {
                out.push_str("ARRAY[");
                self.list(args, out);
                out.push(']');
            }
            (ArrayOp::Row(_), _) => {
                out.push_str("ROW(");
                self.list(args, out);
                out.push(')');
            }
            (ArrayOp::Field(f), [r]) => {
                self.joined(std::slice::from_ref(r), "", out);
                out.push('.');
                out.push_str(&quote_ident(&f.1));
            }
            (ArrayOp::AllNull(nulls), [r]) => {
                out.push('(');
                self.expr(r, out);
                out.push_str(if *nulls { " IS NULL)" } else { " IS NOT NULL)" });
            }
            (ArrayOp::Element | ArrayOp::Slice(_), [array, rest @ ..]) => {
                if matches!(array, X::Column(_)) {
                    self.expr(array, out);
                } else {
                    self.joined(std::slice::from_ref(array), "", out);
                }
                if let ArrayOp::Slice(bounds) = op {
                    return self.slice(bounds, rest, out);
                }
                for e in rest {
                    out.push('[');
                    self.expr(e, out);
                    out.push(']');
                }
            }
            (ArrayOp::Any { test, all }, [x, array]) => {
                out.push('(');
                self.expr(x, out);
                let op = match test {
                    Test::Op(op) => symbol(*op),
                    Test::Func(f) => op_name(*f).unwrap_or("="),
                };
                let _ = write!(out, " {op} {} (", if *all { "ALL" } else { "ANY" });
                self.expr(array, out);
                out.push_str("))");
            }
            (ArrayOp::Call(f), _) => {
                let is = |row: &&crate::pgcat::OpRow| row.proc == f.oid();
                match (pg().operators.iter().find(is), args) {
                    (Some(op), [_, _]) => self.joined(args, &format!(" {} ", op.name), out),
                    _ => self.call(f.name(), args, out),
                }
            }
            _ => self.call("array_set", args, out),
        }
    }

    fn case(&self, e: &X, out: &mut String) {
        let X::Case {
            operand,
            whens,
            otherwise,
        } = e
        else {
            return;
        };
        out.push_str("CASE");
        if let Some(o) = operand {
            out.push(' ');
            self.expr(o, out);
        }
        for (when, then) in whens {
            out.push_str(" WHEN ");
            self.expr(when, out);
            out.push_str(" THEN ");
            self.expr(then, out);
        }
        out.push_str(" ELSE ");
        match otherwise {
            Some(e) => self.expr(e, out),
            None => out.push_str("NULL"),
        }
        out.push_str(" END");
    }

    pub(super) fn expr(&self, e: &X, out: &mut String) {
        match e {
            X::Column(i) => self.column(*i, out),
            X::Literal { value, ty } => constant(value, *ty, self.style, out),
            X::Param { index, ty } => match self.params.get(*index as usize - 1) {
                Some(value) => constant(value, *ty, self.style, out),
                None => {
                    let _ = write!(out, "${index}");
                }
            },
            X::InitRef { index, .. } => self.init(*index, out),
            X::Subplan { index, args, .. } => self.subplan(*index, args, out),
            X::Unary { op, arg } => self.unary(*op, arg, out),
            X::Binary { op, left, right } => {
                let not = *op == BinaryOp::IsNotDistinctFrom;
                out.push_str(if not { "(NOT (" } else { "(" });
                self.expr(left, out);
                let _ = write!(out, " {} ", symbol(*op));
                self.expr(right, out);
                out.push_str(if not { "))" } else { ")" });
            }
            X::And(es) => self.joined(es, " AND ", out),
            X::Or(es) => self.joined(es, " OR ", out),
            X::Cast { arg, to } | X::AssignCast { arg, to } => self.cast(e, arg, *to, out),
            X::Func { func, args } if func.oid() == SCORE => self.score(args, out),
            X::Func { func, args } => self.func(*func, args, out),
            X::Case { .. } => self.case(e, out),
            X::Array { op, args, ty } => self.array(op, args, *ty, out),
            X::InList { arg, list, negated } => {
                out.push('(');
                self.expr(arg, out);
                out.push_str(if *negated {
                    " <> ALL (ARRAY["
                } else {
                    " = ANY (ARRAY["
                });
                self.list(list, out);
                out.push_str("]))");
            }
            X::Coalesce(es) => self.call("COALESCE", es, out),
            X::Extreme { greatest, args } => {
                self.call(if *greatest { "GREATEST" } else { "LEAST" }, args, out);
            }
            X::NullIf { left, right } => {
                self.call("NULLIF", &[(**left).clone(), (**right).clone()], out);
            }
            _ => out.push('?'),
        }
    }

    pub(super) fn sort_key(&self, k: &SortKey) -> String {
        let mut out = self.show(&k.expr);
        if k.descending {
            out.push_str(" DESC");
        }
        match (k.descending, k.nulls_first) {
            (true, false) => out.push_str(" NULLS LAST"),
            (false, true) => out.push_str(" NULLS FIRST"),
            _ => {}
        }
        out
    }

    fn order(&self, keys: &[SortKey], out: &mut String) {
        let keys: Vec<String> = keys.iter().map(|k| self.sort_key(k)).collect();
        let _ = write!(out, "ORDER BY {}", keys.join(", "));
    }

    /// `get_agg_expr`; `direct` prints the arguments that read the group's keys.
    pub(super) fn aggregate(&self, a: &AggExpr, direct: &Printer<'_>) -> String {
        let mut out = format!("{}(", a.func.name());
        if a.distinct {
            out.push_str("DISTINCT ");
        }
        let within = matches!(a.func, AggFunc::Ordered(_));
        if within {
            direct.list(&a.direct, &mut out);
            out.push_str(") WITHIN GROUP (");
        } else if let Some(arg) = &a.arg {
            self.expr(arg, &mut out);
            if let Some(second) = &a.second {
                out.push_str(", ");
                self.expr(second, &mut out);
            }
        } else {
            out.push('*');
        }
        if !a.order.is_empty() {
            if !within {
                out.push(' ');
            }
            self.order(&a.order, &mut out);
        }
        out.push(')');
        if let Some(f) = &a.filter {
            out.push_str(" FILTER (WHERE ");
            self.expr(f, &mut out);
            out.push(')');
        }
        out
    }

    /// A call that gives rows, and its function's name.
    pub(super) fn set(&self, s: &SetCall) -> (String, &'static str) {
        if let (SetFunc::Row, [X::Func { func, .. }]) = (s.func, &s.args[..]) {
            return (self.show(&s.args[0]), func.name());
        }
        let name = set_name(s.func);
        let mut out = String::new();
        self.call(name, &s.args, &mut out);
        (out, name)
    }
}

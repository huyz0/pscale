//! Expressions and values rendered as Postgres SQL, so the same case runs
//! on Postgres and on the executor.

use crate::arrays::{ArrayOp, Bounds, Test};
use crate::expr::{AggFunc, BinaryOp, Expr, UnaryOp};
use crate::scalar::{Style, ops};
use crate::types::{Datum, Field, SqlType};

/// The SQL name of a type, for casts and column definitions.
pub fn type_name(ty: SqlType) -> String {
    ty.to_string()
}

/// A value as a typed SQL literal: `'…'::type`, or `NULL::type`.
pub fn literal(d: &Datum, ty: SqlType) -> String {
    if d.is_null() {
        return format!("NULL::{}", type_name(ty));
    }
    let mut s = String::new();
    ops::output(d, <&Style>::default(), &mut s);
    format!("'{}'::{}", s.replace('\'', "''"), type_name(ty))
}

fn op_sql(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Eq => "=",
        BinaryOp::Ne => "<>",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::IsDistinctFrom => "IS DISTINCT FROM",
        BinaryOp::IsNotDistinctFrom => "IS NOT DISTINCT FROM",
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::Concat => "||",
        BinaryOp::Like => "LIKE",
        BinaryOp::NotLike => "NOT LIKE",
        BinaryOp::ILike => "ILIKE",
        BinaryOp::NotILike => "NOT ILIKE",
    }
}

/// `e` as SQL over columns named by `schema`; parameters are inlined
/// from `params`. Fully parenthesised, so precedence never matters.
pub fn expr(e: &Expr, schema: &[Field], params: &[Datum]) -> String {
    let r = |x: &Expr| expr(x, schema, params);
    let list = |xs: &[Expr]| xs.iter().map(r).collect::<Vec<_>>().join(", ");
    match e {
        Expr::Column(i) => format!("\"{}\"", schema[*i].name),
        Expr::Literal { value, ty } => literal(value, *ty),
        Expr::Param { index, ty } => literal(&params[*index as usize - 1], *ty),
        Expr::Subplan { index, .. } | Expr::InitRef { index, .. } => {
            format!("/* init {index} */ NULL")
        }
        Expr::Unary { op, arg } => match op {
            UnaryOp::Neg => format!("(- {})", r(arg)),
            UnaryOp::Not => format!("(NOT {})", r(arg)),
            UnaryOp::IsNull => format!("({} IS NULL)", r(arg)),
            UnaryOp::IsNotNull => format!("({} IS NOT NULL)", r(arg)),
            UnaryOp::IsTrue => format!("({} IS TRUE)", r(arg)),
            UnaryOp::IsNotTrue => format!("({} IS NOT TRUE)", r(arg)),
            UnaryOp::IsFalse => format!("({} IS FALSE)", r(arg)),
            UnaryOp::IsNotFalse => format!("({} IS NOT FALSE)", r(arg)),
        },
        Expr::Binary { op, left, right } => format!("({} {} {})", r(left), op_sql(*op), r(right)),
        Expr::And(args) => format!("({})", args.iter().map(r).collect::<Vec<_>>().join(" AND ")),
        Expr::Or(args) => format!("({})", args.iter().map(r).collect::<Vec<_>>().join(" OR ")),
        Expr::Cast { arg, to } => format!("CAST({} AS {})", r(arg), type_name(*to)),
        Expr::AssignCast { .. } => unreachable!("the generator makes no assignment casts"),
        Expr::Func { func, args } => {
            if func.name() == "raw_array_subscript_handler" {
                return format!("({})[{}]", r(&args[0]), r(&args[1]));
            }
            // Quoted, a name with a grammar of its own is a plain call.
            let name = match func.name() {
                n @ ("extract" | "overlaps" | "overlay" | "position" | "substring" | "time"
                | "timestamp" | "interval" | "numeric" | "normalize" | "bit" | "char") => {
                    format!("\"{n}\"")
                }
                n => n.into(),
            };
            format!("{name}({})", list(args))
        }
        Expr::Array { op, args, ty } => array(op, args, *ty, r),
        Expr::Case {
            operand,
            whens,
            otherwise,
        } => {
            let mut s = String::from("CASE");
            if let Some(o) = operand {
                s.push(' ');
                s.push_str(&r(o));
            }
            for (w, t) in whens {
                s.push_str(&format!(" WHEN {} THEN {}", r(w), r(t)));
            }
            if let Some(o) = otherwise {
                s.push_str(&format!(" ELSE {}", r(o)));
            }
            s.push_str(" END");
            s
        }
        Expr::InList {
            arg,
            list: l,
            negated,
        } => {
            format!(
                "({} {}IN ({}))",
                r(arg),
                if *negated { "NOT " } else { "" },
                list(l)
            )
        }
        Expr::Coalesce(args) => format!("COALESCE({})", list(args)),
        Expr::Extreme { greatest, args } => {
            let name = if *greatest { "GREATEST" } else { "LEAST" };
            format!("{name}({})", list(args))
        }
        Expr::NullIf { left, right } => format!("NULLIF({}, {})", r(left), r(right)),
    }
}

/// An operation on arrays, whose operands `r` renders.
fn array(op: &ArrayOp, args: &[Expr], ty: SqlType, r: impl Fn(&Expr) -> String) -> String {
    let list = |xs: &[Expr]| xs.iter().map(&r).collect::<Vec<_>>().join(", ");
    match op {
        ArrayOp::Build { .. } => format!("ARRAY[{}]::{}", list(args), type_name(ty)),
        ArrayOp::Element => {
            let at = args[1..].iter().map(|a| format!("[{}]", r(a)));
            format!("({}){}", r(&args[0]), at.collect::<String>())
        }
        ArrayOp::Slice(bounds) => format!("({}){}", r(&args[0]), sliced(bounds, &args[1..], r)),
        // No expression assigns: a function that whoever asks Postgres makes.
        ArrayOp::Set(bounds) => {
            let (array, value) = (&args[0], &args[args.len() - 1]);
            let of = &args[1..args.len() - 1];
            let (name, at) = match bounds {
                Some(b) => ("set_slice", sliced(b, of, &r)),
                None => {
                    let at = of.iter().map(|a| format!("[{}]", r(a)));
                    ("set_element", at.collect::<String>())
                }
            };
            let at = at.replace('\'', "''");
            format!("pg_temp.{name}({}, {}, '{at}')", r(array), r(value))
        }
        ArrayOp::SetJson { .. } => format!("set_json({})", list(args)),
        ArrayOp::Any { test, all } => {
            let word = if *all { "ALL" } else { "ANY" };
            let by = match test {
                Test::Op(op) => op_sql(*op),
                Test::Func(f) => return format!("{}({}) /* {word} */", f.name(), list(args)),
            };
            format!("({} {by} {word} ({}))", r(&args[0]), r(&args[1]))
        }
        ArrayOp::Row(_) => format!("ROW({})", list(args)),
        ArrayOp::Field(f) => format!("({}).{}", r(&args[0]), f.1),
        ArrayOp::AllNull(nulls) => {
            let not = if *nulls { "" } else { "NOT " };
            format!("({} IS {not}NULL)", r(&args[0]))
        }
        ArrayOp::Call(f) => {
            let mut args: Vec<String> = args.iter().map(&r).collect();
            if let (true, Some(last)) = (f.is_variadic(), args.last_mut()) {
                last.insert_str(0, "VARIADIC ");
            }
            format!("{}({})", f.name(), args.join(", "))
        }
    }
}

/// The bounds of a slice, those that `given` has.
fn sliced(bounds: &[Bounds], given: &[Expr], r: impl Fn(&Expr) -> String) -> String {
    let mut given = given.iter().map(r);
    let mut bound = |is: bool| is.then(|| given.next()).flatten().unwrap_or_default();
    let at = bounds
        .iter()
        .map(|b| format!("[{}:{}]", bound(b.lower), bound(b.upper)));
    at.collect()
}

/// `CREATE TEMP TABLE` and `INSERT` for a batch's rows under `name`, with
/// a leading `rid` column numbering the rows from 0.
pub fn table(name: &str, schema: &[Field], rows: &[Vec<Datum>]) -> String {
    let cols: Vec<String> = schema
        .iter()
        .map(|f| format!("\"{}\" {}", f.name, type_name(f.ty)))
        .collect();
    let mut s = format!(
        "CREATE TEMP TABLE {name} (rid integer, {});\n",
        cols.join(", ")
    );
    if !rows.is_empty() {
        s.push_str(&format!("INSERT INTO {name} VALUES\n"));
        let lines: Vec<String> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let vals: Vec<String> = row
                    .iter()
                    .zip(schema)
                    .map(|(d, f)| literal(d, f.ty))
                    .collect();
                format!("({i}, {})", vals.join(", "))
            })
            .collect();
        s.push_str(&lines.join(",\n"));
        s.push_str(";\n");
    }
    s
}

/// An aggregate as SQL: `sum("i") FILTER (WHERE "b")`. The columns of its direct arguments are
/// `group_by`'s.
pub fn agg(a: &crate::expr::AggExpr, schema: &[Field], group_by: &[Expr]) -> String {
    let name = a.func.name();
    let keys: Vec<String> = a
        .order
        .iter()
        .map(|k| {
            let (way, nulls) = (
                if k.descending { "DESC" } else { "ASC" },
                if k.nulls_first { "FIRST" } else { "LAST" },
            );
            format!("{} {way} NULLS {nulls}", expr(&k.expr, schema, &[]))
        })
        .collect();
    let order = match keys.is_empty() {
        true => String::new(),
        false => format!(" ORDER BY {}", keys.join(", ")),
    };
    let arg = match &a.arg {
        None => "*".to_string(),
        Some(e) => format!(
            "{}{}{}{order}",
            if a.distinct { "DISTINCT " } else { "" },
            expr(e, schema, &[]),
            a.second
                .iter()
                .map(|e| format!(", {}", expr(e, schema, &[])))
                .collect::<String>()
        ),
    };
    let call = match a.func {
        AggFunc::Ordered(_) => {
            let direct = a.direct.iter().map(|e| match e {
                Expr::Column(i) => expr(&group_by[*i], schema, &[]),
                e => expr(e, schema, &[]),
            });
            let direct = direct.collect::<Vec<_>>().join(", ");
            format!("{name}({direct}) WITHIN GROUP ({})", order.trim_start())
        }
        _ => format!("{name}({arg})"),
    };
    match &a.filter {
        None => call,
        Some(f) => format!("{call} FILTER (WHERE {})", expr(f, schema, &[])),
    }
}

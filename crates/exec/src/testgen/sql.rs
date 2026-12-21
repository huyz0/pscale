//! Expressions and values rendered as Postgres SQL, so the same case runs
//! on Postgres and on the executor.

use crate::expr::{BinaryOp, Expr, Func, UnaryOp};
use crate::scalar::datetime::DateStyle;
use crate::scalar::ops;
use crate::types::{Datum, Field, SqlType, TypeKind};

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
    ops::output(d, DateStyle::default(), &mut s);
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

fn func_sql(f: Func) -> &'static str {
    match f {
        Func::Abs => "abs",
        Func::Lower => "lower",
        Func::Upper => "upper",
        Func::CharLength => "char_length",
        Func::OctetLength => "octet_length",
        Func::Substr => "substr",
        Func::Floor => "floor",
        Func::Ceil => "ceil",
        Func::Round => "round",
        Func::Sqrt => "sqrt",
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
        Expr::InitRef { index, .. } => format!("/* init {index} */ NULL"),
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
        Expr::Func { func, args } => format!("{}({})", func_sql(*func), list(args)),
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
        Expr::NullIf { left, right } => format!("NULLIF({}, {})", r(left), r(right)),
    }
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

/// Kinds the expression fuzzer draws table columns from.
pub const FUZZ_KINDS: [TypeKind; 8] = [
    TypeKind::Bool,
    TypeKind::Int2,
    TypeKind::Int4,
    TypeKind::Int8,
    TypeKind::Float8,
    TypeKind::Numeric,
    TypeKind::Text,
    TypeKind::Date,
];

/// An aggregate as SQL: `sum("i") FILTER (WHERE "b")`.
pub fn agg(a: &crate::expr::AggExpr, schema: &[Field]) -> String {
    use crate::expr::AggFunc;
    let name = match a.func {
        AggFunc::CountStar | AggFunc::Count => "count",
        AggFunc::Sum => "sum",
        AggFunc::Avg => "avg",
        AggFunc::Min => "min",
        AggFunc::Max => "max",
        AggFunc::BoolAnd => "bool_and",
        AggFunc::BoolOr => "bool_or",
    };
    let arg = match &a.arg {
        None => "*".to_string(),
        Some(e) => format!(
            "{}{}",
            if a.distinct { "DISTINCT " } else { "" },
            expr(e, schema, &[])
        ),
    };
    match &a.filter {
        None => format!("{name}({arg})"),
        Some(f) => format!("{name}({arg}) FILTER (WHERE {})", expr(f, schema, &[])),
    }
}

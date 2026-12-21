//! Statements to executor plans, with the part of Postgres's parse
//! analysis the regression statements need: an unknown-typed string takes
//! the other operand's type (or `text`), numeric operands of different
//! kinds are promoted (`int2 < int4 < int8 < numeric < float8`), a
//! negated number is one constant typed by `make_const`, and every
//! expression is folded as the planner folds it.

use pscale_exec::expr::{BinaryOp, Expr, UnaryOp};
use pscale_exec::plan::TableRef;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops;
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};

use super::sql::{Ast, Unsupported};

/// Why a statement stopped: it is outside what the harness ports, the
/// executor refused it with `0A000` (a type or feature it does not run
/// yet, AC-76), or it raised an error (the message).
#[derive(Debug)]
pub enum Stop {
    Unsupported(Unsupported),
    Refused(String),
    Error(String),
}

impl From<pscale_exec::error::ExecError> for Stop {
    fn from(e: pscale_exec::error::ExecError) -> Stop {
        if e.state == pscale_exec::error::SqlState::FeatureNotSupported {
            Stop::Refused(e.message)
        } else {
            Stop::Error(e.message)
        }
    }
}

pub(super) type R<T> = Result<T, Stop>;

pub(super) fn unsupported<T>(why: impl Into<String>) -> R<T> {
    Err(Stop::Unsupported(why.into()))
}

/// A resolved operand: typed, or a string literal not yet typed.
pub(super) enum Op {
    Typed(Expr, SqlType),
    Unknown(String),
}

/// A type by its SQL name, as the regression files write them.
pub fn sql_type(name: &str) -> R<SqlType> {
    let (base, mods) = match name.split_once('(') {
        Some((b, m)) => (
            b,
            m.trim_end_matches(')')
                .split(',')
                .map(|x| x.trim().parse::<i32>().unwrap_or(-1))
                .collect(),
        ),
        None => (name, vec![]),
    };
    let t = match (base, mods.as_slice()) {
        ("int2" | "smallint", []) => SqlType::INT2,
        ("int4" | "integer" | "int", []) => SqlType::INT4,
        ("int8" | "bigint", []) => SqlType::INT8,
        ("float8" | "double precision", []) => SqlType::FLOAT8,
        ("numeric" | "decimal", []) => SqlType::NUMERIC,
        ("numeric" | "decimal", [p]) => SqlType::numeric(*p, 0),
        ("numeric" | "decimal", [p, s]) => SqlType::numeric(*p, *s),
        // `name` is text that Postgres cuts at 63 bytes and compares
        // bytewise: the regression data's names are short ASCII.
        ("text" | "name", []) => SqlType::TEXT,
        ("varchar" | "character varying", []) => SqlType::of(TypeKind::Varchar),
        ("varchar" | "character varying", [n]) => SqlType::varchar(*n),
        ("bool" | "boolean", []) => SqlType::BOOL,
        ("date", []) => SqlType::DATE,
        ("timestamp", []) => SqlType::TIMESTAMP,
        ("timestamp", [p]) if (0..=6).contains(p) => SqlType::timestamp(*p),
        _ => return unsupported(format!("type {name}")),
    };
    Ok(t)
}

/// A string literal read as `t`: the type's input function, or the text
/// itself (cast to a `varchar(n)`) for the string types.
pub fn input(s: &str, t: SqlType, env: &Env<'_>) -> R<Expr> {
    if t.kind.is_string() {
        let lit = Expr::lit(Datum::Text(s.into()));
        return Ok(if t == SqlType::TEXT {
            lit
        } else {
            Expr::Cast {
                arg: Box::new(lit),
                to: t,
            }
        });
    }
    Ok(Expr::Literal {
        value: ops::parse(s, t, env)?,
        ty: t,
    })
}

fn rank(k: TypeKind) -> Option<u8> {
    Some(match k {
        TypeKind::Int2 => 1,
        TypeKind::Int4 => 2,
        TypeKind::Int8 => 3,
        TypeKind::Numeric => 4,
        TypeKind::Float8 => 5,
        _ => return None,
    })
}

/// A number literal, typed as `make_const` types it.
fn number(n: &str) -> R<(Datum, SqlType)> {
    let plain = n.replace('_', "");
    if !plain.contains(['.', 'e', 'E']) {
        if let Ok(v) = plain.parse::<i32>() {
            return Ok((Datum::Int4(v), SqlType::INT4));
        }
        if let Ok(v) = plain.parse::<i64>() {
            return Ok((Datum::Int8(v), SqlType::INT8));
        }
    }
    Ok((
        ops::parse(&plain, SqlType::NUMERIC, &Env::default())?,
        SqlType::NUMERIC,
    ))
}

pub struct Scope<'a> {
    pub table: Option<(&'a TableRef, Option<&'a str>)>,
    /// The session's settings literals are read under.
    pub env: Env<'static>,
}

impl Scope<'_> {
    pub(super) fn schema(&self) -> Vec<Field> {
        self.table
            .map(|(t, _)| t.columns.clone())
            .unwrap_or_default()
    }

    fn column(&self, qual: Option<&str>, name: &str) -> R<(usize, SqlType)> {
        let Some((t, alias)) = self.table else {
            return unsupported("column without a table");
        };
        if let Some(q) = qual
            && q != alias.unwrap_or(&t.name)
            && q != t.name
        {
            return unsupported(format!("qualifier {q}"));
        }
        match t.columns.iter().position(|c| c.name == name) {
            Some(i) => Ok((i, t.columns[i].ty)),
            None => unsupported(format!("column {name}")),
        }
    }

    pub(super) fn resolve(&self, a: &Ast) -> R<Op> {
        Ok(match a {
            Ast::Str(s) => Op::Unknown(s.clone()),
            Ast::Null => Op::Typed(Expr::null(SqlType::TEXT), SqlType::TEXT),
            Ast::Bool(b) => Op::Typed(Expr::lit(Datum::Bool(*b)), SqlType::BOOL),
            Ast::Num(n) => {
                let (d, t) = number(n)?;
                Op::Typed(Expr::Literal { value: d, ty: t }, t)
            }
            Ast::Col(q, n) => {
                let (i, t) = self.column(q.as_deref(), n)?;
                Op::Typed(Expr::col(i), t)
            }
            Ast::Cast(arg, ty) => {
                let to = sql_type(ty)?;
                match self.resolve(arg)? {
                    // `type 'literal'` and `'literal'::type` are input
                    // functions run at parse time.
                    Op::Unknown(s) => Op::Typed(input(&s, to, &self.env)?, to),
                    Op::Typed(e, _) => Op::Typed(
                        Expr::Cast {
                            arg: Box::new(e),
                            to,
                        },
                        to,
                    ),
                }
            }
            Ast::Unary(op, arg) => {
                let (e, t) = self.typed(arg, None)?;
                let op = match *op {
                    "-" => UnaryOp::Neg,
                    "not" => UnaryOp::Not,
                    "is null" => UnaryOp::IsNull,
                    "is not null" => UnaryOp::IsNotNull,
                    "is true" => UnaryOp::IsTrue,
                    "is not true" => UnaryOp::IsNotTrue,
                    "is false" => UnaryOp::IsFalse,
                    _ => UnaryOp::IsNotFalse,
                };
                let ty = if op == UnaryOp::Neg { t } else { SqlType::BOOL };
                Op::Typed(
                    Expr::Unary {
                        op,
                        arg: Box::new(e),
                    },
                    ty,
                )
            }
            Ast::Binary(op, l, r) if op == "and" || op == "or" => {
                let args = vec![
                    self.typed(l, Some(SqlType::BOOL))?.0,
                    self.typed(r, Some(SqlType::BOOL))?.0,
                ];
                Op::Typed(
                    if op == "and" {
                        Expr::And(args)
                    } else {
                        Expr::Or(args)
                    },
                    SqlType::BOOL,
                )
            }
            Ast::Binary(op, l, r) => {
                let bop = match op.as_str() {
                    "=" => BinaryOp::Eq,
                    "<>" => BinaryOp::Ne,
                    "<" => BinaryOp::Lt,
                    "<=" => BinaryOp::Le,
                    ">" => BinaryOp::Gt,
                    ">=" => BinaryOp::Ge,
                    "+" => BinaryOp::Add,
                    "-" => BinaryOp::Sub,
                    "*" => BinaryOp::Mul,
                    "/" => BinaryOp::Div,
                    "%" => BinaryOp::Mod,
                    "||" => BinaryOp::Concat,
                    "like" => BinaryOp::Like,
                    "not like" => BinaryOp::NotLike,
                    "ilike" => BinaryOp::ILike,
                    "not ilike" => BinaryOp::NotILike,
                    "is distinct from" => BinaryOp::IsDistinctFrom,
                    _ => BinaryOp::IsNotDistinctFrom,
                };
                let (le, re, t) = self.pair(l, r, bop == BinaryOp::Concat)?;
                let ty = if bop.is_arithmetic() {
                    t
                } else if bop == BinaryOp::Concat {
                    SqlType::TEXT
                } else {
                    SqlType::BOOL
                };
                Op::Typed(le.binary(bop, re), ty)
            }
            Ast::Between(x, lo, hi, not) => {
                let ge = Ast::Binary(">=".into(), x.clone(), lo.clone());
                let le = Ast::Binary("<=".into(), x.clone(), hi.clone());
                let both = Ast::Binary("and".into(), Box::new(ge), Box::new(le));
                let e = self.typed(&both, None)?.0;
                let e = if *not {
                    Expr::Unary {
                        op: UnaryOp::Not,
                        arg: Box::new(e),
                    }
                } else {
                    e
                };
                Op::Typed(e, SqlType::BOOL)
            }
            Ast::InList(x, list, negated) => {
                let target = self.common(std::iter::once(&**x).chain(list.iter()))?;
                let arg = self.typed(x, Some(target))?.0;
                let list = list
                    .iter()
                    .map(|e| Ok(self.typed(e, Some(target))?.0))
                    .collect::<R<Vec<_>>>()?;
                Op::Typed(
                    Expr::InList {
                        arg: Box::new(arg),
                        list,
                        negated: *negated,
                    },
                    SqlType::BOOL,
                )
            }
            Ast::Case(..) => return unsupported("CASE"),
            Ast::Agg(..) => return unsupported("an aggregate outside a select list or HAVING"),
            Ast::Func(name, args) => self.func(name, args)?,
        })
    }

    /// The type a set of operands is resolved to: the highest numeric
    /// kind, else the first typed operand's, else `text`.
    pub(super) fn common<'a>(&self, items: impl Iterator<Item = &'a Ast>) -> R<SqlType> {
        let mut best: Option<SqlType> = None;
        for a in items {
            if let Op::Typed(e, t) = self.resolve(a)? {
                let is_null = matches!(
                    e,
                    Expr::Literal {
                        value: Datum::Null,
                        ..
                    }
                );
                best = match best {
                    _ if is_null => best,
                    None => Some(t),
                    Some(b) => match (rank(b.kind), rank(t.kind)) {
                        (Some(x), Some(y)) if y > x => Some(SqlType::of(t.kind)),
                        (Some(x), Some(y)) if y < x => Some(SqlType::of(b.kind)),
                        _ if b.kind != t.kind && b.kind.is_string() && t.kind.is_string() => {
                            Some(SqlType::TEXT)
                        }
                        _ => Some(b),
                    },
                };
            }
        }
        Ok(best.unwrap_or(SqlType::TEXT))
    }

    pub(super) fn pair(&self, l: &Ast, r: &Ast, concat: bool) -> R<(Expr, Expr, SqlType)> {
        let mut t = self.common([l, r].into_iter())?;
        if concat {
            t = SqlType::TEXT;
        }
        let le = self.typed(l, Some(t))?;
        let re = self.typed(r, Some(t))?;
        Ok((le.0, re.0, t))
    }

    /// `a` as an expression, cast to `want` where Postgres casts
    /// implicitly (numeric promotion, strings, date to timestamp).
    pub(super) fn typed(&self, a: &Ast, want: Option<SqlType>) -> R<(Expr, SqlType)> {
        match (self.resolve(a)?, want) {
            (Op::Unknown(s), Some(t)) => Ok((input(&s, t, &self.env)?, t)),
            (Op::Unknown(s), None) => Ok((Expr::lit(Datum::Text(s.into())), SqlType::TEXT)),
            (
                Op::Typed(
                    Expr::Literal {
                        value: Datum::Null, ..
                    },
                    _,
                ),
                Some(t),
            ) => Ok((Expr::null(t), t)),
            (Op::Typed(e, t), Some(w)) if t.kind != w.kind => {
                let ok = matches!((rank(t.kind), rank(w.kind)), (Some(x), Some(y)) if x < y)
                    || (w.kind == TypeKind::Text)
                    || (t.kind == TypeKind::Date && w.kind == TypeKind::Timestamp);
                if !ok {
                    return Ok((e, t));
                }
                Ok((
                    Expr::Cast {
                        arg: Box::new(e),
                        to: SqlType::of(w.kind),
                    },
                    SqlType::of(w.kind),
                ))
            }
            (Op::Typed(e, t), _) => Ok((e, t)),
        }
    }

    /// The expression as the planner hands it to the executor: typed
    /// (unknown strings as text), IN lists lowered, constants folded.
    pub fn plan_expr(&self, a: &Ast, want: Option<SqlType>) -> R<Expr> {
        let (e, _) = self.typed(a, want)?;
        let schema = self.schema();
        if let Err(x) = e.ty(&schema) {
            return unsupported(format!("typing: {}", x.message));
        }
        Ok(e.lower_in_lists().fold(&schema)?)
    }
}

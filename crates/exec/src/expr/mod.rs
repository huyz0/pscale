//! Scalar and aggregate expressions over a node's input columns.
//!
//! Columns are referenced by ordinal in the input schema. The planner
//! inserts casts so that both sides of an operator have the same kind;
//! [`Expr::ty`] checks that and gives the result type.

mod agg;
mod fold;
mod in_list;
mod typing;
mod window;

pub use crate::func::Func;
pub use agg::{AggExpr, AggFunc, JsonAgg, Ordered, Regr};
pub use fold::Folding;
pub(crate) use typing::binary_type;
pub use typing::can_cast;
pub use window::{Bound, Exclude, Frame, FrameMode, WindowFunc};

use crate::arrays::ArrayOp;
use crate::types::{Datum, SqlType};

/// A binary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BinaryOp {
    /// `=`.
    Eq,
    /// `<>`.
    Ne,
    /// `<`.
    Lt,
    /// `<=`.
    Le,
    /// `>`.
    Gt,
    /// `>=`.
    Ge,
    /// `IS DISTINCT FROM`: never null.
    IsDistinctFrom,
    /// `IS NOT DISTINCT FROM`: never null.
    IsNotDistinctFrom,
    /// `+`.
    Add,
    /// `-`.
    Sub,
    /// `*`.
    Mul,
    /// `/`: integer division truncates toward zero.
    Div,
    /// `%`: the sign of the dividend.
    Mod,
    /// `||` on strings.
    Concat,
    /// `LIKE`.
    Like,
    /// `NOT LIKE`.
    NotLike,
    /// `ILIKE`.
    ILike,
    /// `NOT ILIKE`.
    NotILike,
}

impl BinaryOp {
    /// Whether the operator compares and yields `boolean`.
    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Gt
                | BinaryOp::Ge
                | BinaryOp::IsDistinctFrom
                | BinaryOp::IsNotDistinctFrom
        )
    }

    /// Whether the operator is arithmetic.
    pub fn is_arithmetic(self) -> bool {
        matches!(
            self,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
        )
    }

    /// Whether the operator matches a pattern.
    pub fn is_pattern(self) -> bool {
        matches!(
            self,
            BinaryOp::Like | BinaryOp::NotLike | BinaryOp::ILike | BinaryOp::NotILike
        )
    }
}

/// A unary operator or test.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UnaryOp {
    /// Arithmetic `-`.
    Neg,
    /// `NOT`, three-valued.
    Not,
    /// `IS NULL`.
    IsNull,
    /// `IS NOT NULL`.
    IsNotNull,
    /// `IS TRUE`.
    IsTrue,
    /// `IS NOT TRUE`.
    IsNotTrue,
    /// `IS FALSE`.
    IsFalse,
    /// `IS NOT FALSE`.
    IsNotFalse,
}

/// A scalar expression.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Expr {
    /// The input's column at this ordinal.
    Column(usize),
    /// A constant of a type; a null literal still has one.
    Literal {
        /// The value.
        value: Datum,
        /// Its type.
        ty: SqlType,
    },
    /// `$n`, 1-based, bound at execution.
    Param {
        /// The parameter number, from 1.
        index: u32,
        /// Its type as the statement was prepared.
        ty: SqlType,
    },
    /// The result of the query's init value at this index, computed once
    /// before any row is read ([`crate::plan::Query::init`]).
    InitRef {
        /// The index in `Query::init`.
        index: usize,
        /// Its type.
        ty: SqlType,
    },
    /// What a subquery that reads the row gives for it: init value `index`, an
    /// [`InitValue::Subplan`](crate::plan::InitValue::Subplan) or a
    /// [`Set`](crate::plan::InitValue::Set).
    Subplan {
        /// The index in `Query::init`.
        index: usize,
        /// What it reads of the row, with their types.
        args: Vec<(Expr, SqlType)>,
        /// The type of what it gives.
        ty: SqlType,
    },
    /// A unary operator.
    Unary {
        /// The operator.
        op: UnaryOp,
        /// Its operand.
        arg: Box<Expr>,
    },
    /// A binary operator; both sides have the same kind.
    Binary {
        /// The operator.
        op: BinaryOp,
        /// The left operand.
        left: Box<Expr>,
        /// The right operand.
        right: Box<Expr>,
    },
    /// `AND` of two or more, three-valued: false wins over null.
    And(Vec<Expr>),
    /// `OR` of two or more, three-valued: true wins over null.
    Or(Vec<Expr>),
    /// `CAST(arg AS to)`.
    Cast {
        /// The value.
        arg: Box<Expr>,
        /// The target type.
        to: SqlType,
    },
    /// An assignment cast, as `INSERT` and `UPDATE` coerce a value to a
    /// column's type: a cast to `to`, except that a string longer than a
    /// `varchar(n)` raises `22001` unless the excess is all spaces, where
    /// `CAST` would truncate (Postgres's `varchar(.., isExplicit = false)`).
    AssignCast {
        /// The value.
        arg: Box<Expr>,
        /// The column's type.
        to: SqlType,
    },
    /// A scalar function call.
    Func {
        /// The function.
        func: Func,
        /// Its arguments.
        args: Vec<Expr>,
    },
    /// `CASE [operand] WHEN .. THEN .. [ELSE ..] END`.
    Case {
        /// The simple form's operand, compared with `=` to each `WHEN`.
        operand: Option<Box<Expr>>,
        /// `(when, then)` pairs, tried in order.
        whens: Vec<(Expr, Expr)>,
        /// `ELSE`, or null.
        otherwise: Option<Box<Expr>>,
    },
    /// An operation on arrays.
    Array {
        /// The operation.
        op: ArrayOp,
        /// Its arguments.
        args: Vec<Expr>,
        /// Its result's type.
        ty: SqlType,
    },
    /// `arg [NOT] IN (list)`, null when no element matches and one is null.
    InList {
        /// The tested value.
        arg: Box<Expr>,
        /// The candidates.
        list: Vec<Expr>,
        /// `NOT IN`.
        negated: bool,
    },
    /// `COALESCE(args)`: the first non-null.
    Coalesce(Vec<Expr>),
    /// `GREATEST(args)` or `LEAST(args)`: nulls are passed over.
    Extreme {
        /// The largest, not the smallest.
        greatest: bool,
        /// Values of one type.
        args: Vec<Expr>,
    },
    /// `NULLIF(left, right)`: null when equal, else `left`. A date or a
    /// timestamp may be compared with a wider type of a time.
    NullIf {
        /// The value returned.
        left: Box<Expr>,
        /// The value compared.
        right: Box<Expr>,
    },
}

impl Expr {
    /// A column reference.
    pub fn col(index: usize) -> Expr {
        Expr::Column(index)
    }

    /// A non-null literal of the value's own type.
    ///
    /// # Panics
    /// On `Datum::Null`, whose type is unknown: use [`Expr::null`].
    pub fn lit(value: Datum) -> Expr {
        let kind = value
            .kind()
            .expect("a null literal needs a type: use Expr::null");
        Expr::Literal {
            value,
            ty: SqlType::of(kind),
        }
    }

    /// A typed null literal.
    pub fn null(ty: SqlType) -> Expr {
        Expr::Literal {
            value: Datum::Null,
            ty,
        }
    }

    /// `self op right`.
    pub fn binary(self, op: BinaryOp, right: Expr) -> Expr {
        Expr::Binary {
            op,
            left: Box::new(self),
            right: Box::new(right),
        }
    }

    /// `op self`.
    pub fn unary(self, op: UnaryOp) -> Expr {
        Expr::Unary {
            op,
            arg: Box::new(self),
        }
    }

    /// `CAST(self AS to)`.
    pub fn cast(self, to: SqlType) -> Expr {
        Expr::Cast {
            arg: Box::new(self),
            to,
        }
    }

    /// The assignment cast of `self` to a column of type `to`.
    pub fn assign_cast(self, to: SqlType) -> Expr {
        Expr::AssignCast {
            arg: Box::new(self),
            to,
        }
    }

    /// Calls `f` on this expression and every expression inside it.
    pub fn visit(&self, f: &mut impl FnMut(&Expr)) {
        f(self);
        match self {
            Expr::Column(_) | Expr::Literal { .. } | Expr::Param { .. } | Expr::InitRef { .. } => {}
            Expr::Subplan { args, .. } => args.iter().for_each(|(a, _)| a.visit(f)),
            Expr::Unary { arg, .. } | Expr::Cast { arg, .. } | Expr::AssignCast { arg, .. } => {
                arg.visit(f)
            }
            Expr::Binary { left, right, .. } | Expr::NullIf { left, right } => {
                left.visit(f);
                right.visit(f);
            }
            Expr::And(args)
            | Expr::Or(args)
            | Expr::Func { args, .. }
            | Expr::Array { args, .. }
            | Expr::Extreme { args, .. }
            | Expr::Coalesce(args) => {
                args.iter().for_each(|a| a.visit(f));
            }
            Expr::Case {
                operand,
                whens,
                otherwise,
            } => {
                operand.iter().chain(otherwise).for_each(|e| e.visit(f));
                for (w, t) in whens {
                    w.visit(f);
                    t.visit(f);
                }
            }
            Expr::InList { arg, list, .. } => {
                arg.visit(f);
                list.iter().for_each(|e| e.visit(f));
            }
        }
    }
}

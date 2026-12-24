//! The bound form of a statement: expressions over typed columns with stable ids, and a
//! logical plan of relations. Names, types, operators and casts are resolved; nothing is
//! chosen about how to execute it.

use pscale_exec::arrays::ArrayFunc;
pub use pscale_exec::arrays::Bounds;
use pscale_exec::expr::Func;

use crate::types::{Oid, SqlType};

mod agg;
mod rel;
mod written;
pub use agg::AggCall;
pub use rel::{Common, JoinKind, Rel, SetCall, SortKey};
pub use written::Form;

/// A column's id, unique within one statement. Expressions name columns by id, so rewrites
/// can move them between relations without renumbering.
pub type ColId = u32;

/// A literal's value as the grammar gives it, before any input function runs.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// `NULL`.
    Null,
    /// `TRUE` or `FALSE`.
    Bool(bool),
    /// An integer literal that fits `int4` (typed `int4`) or `int8` (typed `int8`).
    Int(i64),
    /// A numeric literal's text, typed `numeric`.
    Numeric(String),
    /// A string literal's text, typed `unknown` until something coerces it.
    Str(String),
}

/// How a cast converts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastKind {
    /// Same representation.
    Relabel,
    /// A `pg_cast` function.
    Func(Oid),
    /// Output then input function; from `unknown` it is the target's input function alone.
    Io,
    /// The target's length coercion (`varchar(n)`, `numeric(p,s)`): explicit truncates where
    /// assignment raises.
    Typmod {
        /// `CAST` semantics rather than assignment's.
        explicit: bool,
    },
}

/// `IS TRUE` and its kin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoolTest {
    /// `IS TRUE`.
    IsTrue,
    /// `IS NOT TRUE`.
    IsNotTrue,
    /// `IS FALSE`.
    IsFalse,
    /// `IS NOT FALSE`.
    IsNotFalse,
    /// `IS UNKNOWN`.
    IsUnknown,
    /// `IS NOT UNKNOWN`.
    IsNotUnknown,
}

/// A bound scalar expression.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    /// A column of an input relation.
    Col {
        /// Its id.
        id: ColId,
        /// Its type.
        ty: SqlType,
    },
    /// A literal.
    Const {
        /// The value.
        value: Value,
        /// `unknown`, `bool`, `int4`, `int8` or `numeric`.
        ty: SqlType,
        /// The literal's index among the statement's literal tokens, if the plan cache may
        /// substitute it (OQ-52); `None` when pinned.
        slot: Option<u32>,
    },
    /// `$n`, from 1.
    Param {
        /// The number.
        n: u32,
        /// Its type as inferred or declared.
        ty: SqlType,
    },
    /// A cast.
    Cast {
        /// The value.
        arg: Box<Expr>,
        /// The target type.
        ty: SqlType,
        /// How it converts.
        kind: CastKind,
        /// Whether the text asks for it.
        form: Form,
    },
    /// An operator call, by `pg_operator` OID.
    Op {
        /// The operator.
        oid: Oid,
        /// One or two arguments, already coerced to its declared types.
        args: Vec<Expr>,
        /// The result type.
        ty: SqlType,
    },
    /// A function call, by `pg_proc` OID.
    Func {
        /// The function.
        oid: Oid,
        /// The arguments, coerced.
        args: Vec<Expr>,
        /// The result type.
        ty: SqlType,
        /// How it was written.
        form: Form,
    },
    /// `AND`, two or more.
    And(Vec<Expr>),
    /// `OR`, two or more.
    Or(Vec<Expr>),
    /// `NOT`.
    Not(Box<Expr>),
    /// `IS [NOT] NULL`.
    IsNull {
        /// The value.
        arg: Box<Expr>,
        /// `IS NOT NULL`.
        negated: bool,
    },
    /// `IS [NOT] TRUE`, `FALSE`, `UNKNOWN`.
    BoolTest {
        /// The value.
        arg: Box<Expr>,
        /// Which test.
        test: BoolTest,
    },
    /// `IS [NOT] DISTINCT FROM` through an equality operator.
    Distinct {
        /// The `=` operator chosen.
        eq: Oid,
        /// The two values, coerced to its arguments.
        args: Vec<Expr>,
        /// `IS NOT DISTINCT FROM`.
        negated: bool,
    },
    /// A searched `CASE`; the simple form is bound to this with `operand = value` tests.
    Case {
        /// What each `WHEN` is compared with and the comparison's `pg_operator` OID, where the
        /// value differs from call to call and so must be computed once: a condition is then the
        /// value to compare it with.
        operand: Option<(Box<Expr>, Oid)>,
        /// `(condition, result)` pairs.
        whens: Vec<(Expr, Expr)>,
        /// `ELSE`, if given.
        otherwise: Option<Box<Expr>>,
        /// The result type.
        ty: SqlType,
        /// Whether it is the simple form.
        form: Form,
    },
    /// `COALESCE`.
    Coalesce {
        /// The arguments, coerced to the common type.
        args: Vec<Expr>,
        /// The common type.
        ty: SqlType,
    },
    /// `GREATEST` or `LEAST`.
    Extreme {
        /// `GREATEST`.
        greatest: bool,
        /// The arguments, coerced to the common type.
        args: Vec<Expr>,
        /// The common type.
        ty: SqlType,
    },
    /// `NULLIF(a, b)`.
    NullIf {
        /// The `=` operator chosen.
        eq: Oid,
        /// The two values, coerced to its arguments.
        args: Vec<Expr>,
        /// The first argument's type.
        ty: SqlType,
    },
    /// `x IN (list)` (`=` per element, OR-ed) or `x NOT IN (list)` (`<>`, AND-ed), with one
    /// operator over the common type, as Postgres's `ScalarArrayOpExpr`.
    InList {
        /// The value tested, coerced to the common type.
        arg: Box<Expr>,
        /// The candidates, coerced.
        list: Vec<Expr>,
        /// The operator: `=` for `IN`, `<>` for `NOT IN`.
        op: Oid,
        /// `NOT IN`: every element must satisfy `op` (AND); else any (OR).
        all: bool,
    },
    /// An operation on arrays.
    Array {
        /// The operation.
        form: ArrayForm,
        /// Its operands, coerced.
        args: Vec<Expr>,
        /// The result type.
        ty: SqlType,
    },
    /// An aggregate call, the index into the enclosing select's aggregate list.
    Agg {
        /// The index.
        index: usize,
        /// Its result type.
        ty: SqlType,
    },
    /// A call of a function that gives rows, by `pg_proc` OID, in a select list: only while it
    /// is bound, as [`Rel::Expand`] then has it.
    Set {
        /// The function.
        oid: Oid,
        /// Its arguments, coerced.
        args: Vec<Expr>,
        /// The type of its one column.
        ty: SqlType,
    },
    /// The value of an uncorrelated scalar subquery the planner computes once, before any
    /// row is read: the index of its init value.
    Init {
        /// The index.
        index: usize,
        /// Its type.
        ty: SqlType,
    },
    /// A subquery used as a value.
    Subquery {
        /// The form.
        kind: SubqueryKind,
        /// The subquery; its output's first column is the value compared or returned.
        rel: Box<Rel>,
        /// Its type: `bool` for `EXISTS` and `IN`, the column's for a scalar subquery.
        ty: SqlType,
        /// Whether it reads columns of an enclosing query.
        correlated: bool,
    },
}

/// What an [`Expr::Array`] does with its operands.
#[derive(Clone, Debug, PartialEq)]
pub enum ArrayForm {
    /// `ARRAY[..]`: elements, or, `nested`, arrays of the result's own type.
    Build {
        /// Whether they are arrays.
        nested: bool,
    },
    /// `a[i][j]`: the array and a subscript for each dimension.
    Element,
    /// `a[i:j]`: the array and the bounds that are given.
    Slice(Vec<Bounds>),
    /// `SET a[i] = x`, or, with bounds, `SET a[i:j] = b`: the array, the subscripts, and what is
    /// assigned; the array that comes of it.
    Set(Option<Vec<Bounds>>),
    /// `SET j[a] = x` of a `jsonb`: it, the subscripts as an array of texts, and what is assigned.
    SetJson {
        /// Whether the first subscript is a number.
        numbered: bool,
    },
    /// A call of the function with this `pg_proc` OID whose last argument, an array, holds its
    /// last arguments.
    Variadic(Oid),
    /// `x op ANY (a)`, or `x op ALL (a)`: the value and the array.
    Any {
        /// The operator, by `pg_operator` OID.
        op: Oid,
        /// Whether it is `ALL`.
        all: bool,
    },
}

/// A subquery's form.
#[derive(Clone, Debug, PartialEq)]
pub enum SubqueryKind {
    /// `EXISTS (...)`.
    Exists,
    /// `x op ANY (...)`, which `IN` is: true when the operator holds for a row.
    Any {
        /// The tested value.
        arg: Box<Expr>,
        /// The operator, by `pg_operator` OID.
        op: Oid,
    },
    /// `(SELECT one column)`: its single row's value.
    Scalar,
}

impl Expr {
    /// The expression's type.
    pub fn ty(&self) -> SqlType {
        use crate::types::BOOL;
        match self {
            Expr::Col { ty, .. }
            | Expr::Const { ty, .. }
            | Expr::Param { ty, .. }
            | Expr::Cast { ty, .. }
            | Expr::Op { ty, .. }
            | Expr::Func { ty, .. }
            | Expr::Set { ty, .. }
            | Expr::Array { ty, .. }
            | Expr::Case { ty, .. }
            | Expr::Coalesce { ty, .. }
            | Expr::Extreme { ty, .. }
            | Expr::NullIf { ty, .. }
            | Expr::Agg { ty, .. }
            | Expr::Init { ty, .. }
            | Expr::Subquery { ty, .. } => *ty,
            Expr::And(_)
            | Expr::Or(_)
            | Expr::Not(_)
            | Expr::IsNull { .. }
            | Expr::BoolTest { .. }
            | Expr::Distinct { .. }
            | Expr::InList { .. } => SqlType::new(BOOL),
        }
    }

    /// Calls `f` on this expression and each one inside it, subqueries' own expressions
    /// excluded.
    pub fn visit(&self, f: &mut impl FnMut(&Expr)) {
        f(self);
        self.children().for_each(|c| c.visit(f));
    }

    /// The direct sub-expressions.
    pub fn children(&self) -> Box<dyn Iterator<Item = &Expr> + '_> {
        match self {
            Expr::Col { .. }
            | Expr::Const { .. }
            | Expr::Param { .. }
            | Expr::Agg { .. }
            | Expr::Init { .. } => Box::new(std::iter::empty()),
            Expr::Cast { arg, .. }
            | Expr::Not(arg)
            | Expr::IsNull { arg, .. }
            | Expr::BoolTest { arg, .. } => Box::new(std::iter::once(&**arg)),
            Expr::Op { args, .. }
            | Expr::Func { args, .. }
            | Expr::Set { args, .. }
            | Expr::Array { args, .. }
            | Expr::And(args)
            | Expr::Or(args)
            | Expr::Distinct { args, .. }
            | Expr::Coalesce { args, .. }
            | Expr::Extreme { args, .. }
            | Expr::NullIf { args, .. } => Box::new(args.iter()),
            Expr::Case {
                operand,
                whens,
                otherwise,
                ..
            } => Box::new(
                operand
                    .iter()
                    .map(|(e, _)| &**e)
                    .chain(whens.iter().flat_map(|(c, r)| [c, r]))
                    .chain(otherwise.as_deref()),
            ),
            Expr::InList { arg, list, .. } => Box::new(std::iter::once(&**arg).chain(list)),
            Expr::Subquery { kind, .. } => match kind {
                SubqueryKind::Any { arg, .. } => Box::new(std::iter::once(&**arg)),
                _ => Box::new(std::iter::empty()),
            },
        }
    }

    /// Mutable access to the direct sub-expressions.
    pub fn children_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            Expr::Col { .. }
            | Expr::Const { .. }
            | Expr::Param { .. }
            | Expr::Agg { .. }
            | Expr::Init { .. } => Vec::new(),
            Expr::Cast { arg, .. }
            | Expr::Not(arg)
            | Expr::IsNull { arg, .. }
            | Expr::BoolTest { arg, .. } => vec![&mut **arg],
            Expr::Op { args, .. }
            | Expr::Func { args, .. }
            | Expr::Set { args, .. }
            | Expr::Array { args, .. }
            | Expr::And(args)
            | Expr::Or(args)
            | Expr::Distinct { args, .. }
            | Expr::Coalesce { args, .. }
            | Expr::Extreme { args, .. }
            | Expr::NullIf { args, .. } => args.iter_mut().collect(),
            Expr::Case {
                operand,
                whens,
                otherwise,
                ..
            } => {
                let mut v: Vec<&mut Expr> = Vec::new();
                v.extend(operand.as_mut().map(|(e, _)| &mut **e));
                for (c, r) in whens.iter_mut() {
                    v.push(c);
                    v.push(r);
                }
                v.extend(otherwise.as_deref_mut());
                v
            }
            Expr::InList { arg, list, .. } => {
                let mut v = vec![&mut **arg];
                v.extend(list.iter_mut());
                v
            }
            Expr::Subquery { kind, .. } => match kind {
                SubqueryKind::Any { arg, .. } => vec![&mut **arg],
                _ => Vec::new(),
            },
        }
    }

    /// The column ids this expression reads, subqueries' outer references included.
    pub fn columns(&self, out: &mut Vec<ColId>) {
        self.visit(&mut |e| match e {
            Expr::Col { id, .. } => out.push(*id),
            Expr::Subquery {
                rel,
                correlated: true,
                ..
            } => rel.free_columns(out),
            _ => {}
        });
    }

    /// Whether it calls a function that may give another value on every call.
    pub fn is_volatile(&self) -> bool {
        let mut volatile = false;
        self.visit(&mut |e| {
            volatile |= matches!(e, Expr::Func { oid, .. }
                if Func::by_oid(*oid).is_some_and(Func::is_volatile)
                    || ArrayFunc::by_oid(*oid).is_some_and(ArrayFunc::is_volatile));
        });
        volatile
    }

    /// Whether it or a subquery in it calls such a function.
    pub fn draws(&self) -> bool {
        let mut draws = self.is_volatile();
        self.visit(&mut |e| {
            draws = draws || matches!(e, Expr::Subquery { rel, .. } if rel.draws());
        });
        draws
    }

    /// Whether it calls a function that does something ([`Func::acts`]).
    pub fn acts(&self) -> bool {
        let mut acts = false;
        self.visit(&mut |e| {
            acts |=
                matches!(e, Expr::Func { oid, .. } if Func::by_oid(*oid).is_some_and(Func::acts));
        });
        acts
    }

    /// Whether it holds a call that gives rows.
    pub fn gives_rows(&self) -> bool {
        let mut gives = false;
        self.visit(&mut |e| gives = gives || matches!(e, Expr::Set { .. }));
        gives
    }

    /// `true` when the expression reads no column and holds no aggregate or subquery.
    pub fn is_constant(&self) -> bool {
        let mut c = true;
        self.visit(&mut |e| {
            if matches!(
                e,
                Expr::Col { .. } | Expr::Agg { .. } | Expr::Set { .. } | Expr::Subquery { .. }
            ) {
                c = false;
            }
        });
        c
    }
}

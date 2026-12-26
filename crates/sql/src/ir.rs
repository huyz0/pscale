//! The bound form of a statement: expressions over typed columns with stable ids, and a
//! logical plan of relations. Names, types, operators and casts are resolved; nothing is
//! chosen about how to execute it.

use std::sync::Arc;

pub use pscale_exec::arrays::Bounds;

use crate::types::{Oid, SqlType};

mod about;
mod agg;
mod expr;
mod grow;
mod marks;
mod rel;
mod window;
mod written;
pub use agg::AggCall;
pub use marks::{Leaf, Mark};
pub use rel::{Common, JoinKind, Rel, SetCall, SortKey};
pub use window::{FrameBound, WindowCall, WindowFrame};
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
    /// A window function call, the index into the enclosing select's list of them: only while it
    /// is bound, as [`Rel::Window`] then has it.
    Window {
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
        /// Which of its columns it stands for, from 0.
        column: u16,
        /// The type of that.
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
    /// What a subquery that reads the row gives for it: the index of its init value. Only the planner
    /// makes these, of a [`Expr::Subquery`].
    Subplan {
        /// The index.
        index: usize,
        /// What it reads of the row.
        args: Vec<Expr>,
        /// The type of what it gives.
        ty: SqlType,
    },
    /// A subquery used as a value.
    Subquery {
        /// The form.
        kind: SubqueryKind,
        /// The subquery; its output's first columns are the values compared or returned.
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
    /// `ROW(..)`, or a whole row of a table: the fields.
    Row {
        /// Their names.
        names: Arc<[Arc<str>]>,
        /// The item of `FROM` whose row it is, if it is one's; empty for one that is no `ROW(..)` of the
        /// text either, as one that was made a table's.
        whole: Option<Arc<str>>,
        /// Whether a value comes before the fields, where whose null the record is one.
        guarded: bool,
    },
    /// `(r).f`: the field of a record at this place, from 0, and its name.
    Field(usize, Arc<str>),
    /// `r IS NULL` of a record: whether all its fields are null, or, if not that, whether none is.
    AllNull(bool),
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
    /// `x op ANY (...)`, which `IN` is: true when the operator holds for a row, or, for values in
    /// parentheses, when every one of their operators does.
    Any {
        /// The tested values.
        args: Vec<Expr>,
        /// The operator of each, by `pg_operator` OID.
        ops: Vec<Oid>,
        /// Whether a row counts when the test is false instead.
        not: bool,
    },
    /// `(SELECT one column)`: its single row's value.
    Scalar,
}

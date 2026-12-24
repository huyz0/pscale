//! The physical plan: the tree `pscale-sql`'s planner lowers a statement to.
//!
//! Expressions in a node refer to its input's columns by ordinal. A scan's
//! filter refers to the table's columns, before its projection. A join's
//! output is the left input's columns then the right's (the left's alone
//! for semi and anti joins), and its key and residual expressions refer to
//! that concatenation.

mod joined;
mod schema;
mod test;

pub use joined::Joined;
pub use test::range_tests;

use crate::expr::{AggExpr, Expr, Frame, WindowFunc};
use crate::sets::SetFunc;
use crate::types::{Field, Schema};

/// A table's identity and columns, as the catalog resolved them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableRef {
    /// The table's id in its database's catalog.
    pub id: u64,
    /// Its name, for errors and `EXPLAIN`.
    pub name: String,
    /// What the query calls it instead, for `EXPLAIN`, whose plans alone have it.
    pub alias: Option<String>,
    /// Every column, in attribute order.
    pub columns: Vec<Field>,
    /// The primary key's columns, by ordinal in `columns`.
    pub primary_key: Vec<usize>,
}

/// A secondary or primary index of a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexRef {
    /// The index's id in the catalog.
    pub id: u64,
    /// Its name.
    pub name: String,
    /// The indexed columns, by ordinal in the table.
    pub columns: Vec<usize>,
    /// Whether it is unique.
    pub unique: bool,
}

/// How an index measures how near a value is. The order is that of the distance, the smallest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measure {
    /// `l2_distance`, `<->`.
    L2,
    /// `vector_negative_inner_product`, `<#>`.
    InnerProduct,
    /// `cosine_distance`, `<=>`.
    Cosine,
}

/// An index that finds the rows with a column nearest to a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearRef {
    /// The index's id in the catalog.
    pub id: u64,
    /// Its name.
    pub name: String,
    /// The indexed column, by ordinal in the table.
    pub column: usize,
    /// What it orders by.
    pub measure: Measure,
}

/// One end of an index range: a key prefix and whether it is included.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyBound {
    /// Values for a prefix of the index's columns.
    pub values: Vec<Expr>,
    /// Whether keys equal to the prefix are in the range.
    pub inclusive: bool,
}

/// What one column of an index is to equal in a scan by several keys.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyPart {
    /// This value.
    One(Expr),
    /// Any of these.
    List(Vec<Expr>),
    /// Any element of this array.
    Array(Expr),
}

impl KeyPart {
    /// The expressions it reads.
    pub fn exprs(&self) -> &[Expr] {
        match self {
            KeyPart::One(e) | KeyPart::Array(e) => std::slice::from_ref(e),
            KeyPart::List(es) => es,
        }
    }

    /// The same, to be changed.
    pub fn exprs_mut(&mut self) -> &mut [Expr] {
        match self {
            KeyPart::One(e) | KeyPart::Array(e) => std::slice::from_mut(e),
            KeyPart::List(es) => es,
        }
    }
}

/// A join's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JoinKind {
    /// Rows that match.
    Inner,
    /// Every left row; the right's columns null where nothing matched.
    Left,
    /// Left rows with at least one match (`EXISTS`, `IN`); left columns only.
    Semi,
    /// Left rows with no match (`NOT EXISTS`); left columns only.
    Anti,
    /// Left rows whose key equals none of the right's for certain (`NOT IN`): all of them beside no
    /// rows, else those whose key is not null, and none if one of the right's is. A hash join of
    /// one key and no further condition; left columns only.
    NotIn,
}

impl JoinKind {
    /// Whether it gives some of the left rows, and nothing of the right.
    pub fn narrows(self) -> bool {
        matches!(self, JoinKind::Semi | JoinKind::Anti | JoinKind::NotIn)
    }
}

/// One `ORDER BY` key.
#[derive(Clone, Debug, PartialEq)]
pub struct SortKey {
    /// The value sorted on.
    pub expr: Expr,
    /// `DESC`.
    pub descending: bool,
    /// `NULLS FIRST`; Postgres's default is nulls last for `ASC`, first for `DESC`.
    pub nulls_first: bool,
}

impl SortKey {
    /// `expr ASC` with Postgres's default `NULLS LAST`.
    pub fn asc(expr: Expr) -> SortKey {
        SortKey {
            expr,
            descending: false,
            nulls_first: false,
        }
    }

    /// `expr DESC` with Postgres's default `NULLS FIRST`.
    pub fn desc(expr: Expr) -> SortKey {
        SortKey {
            expr,
            descending: true,
            nulls_first: true,
        }
    }
}

/// A call of a function that gives rows.
#[derive(Clone, Debug, PartialEq)]
pub struct SetCall {
    /// The function.
    pub func: SetFunc,
    /// Its arguments, over the input's columns.
    pub args: Vec<Expr>,
    /// The columns it gives.
    pub cols: Vec<Field>,
}

/// A plan node.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum PhysicalPlan {
    /// Literal rows (`VALUES`, or a `SELECT` with no `FROM` as one row).
    Values {
        /// The output columns.
        schema: Schema,
        /// Rows of expressions over no input.
        rows: Vec<Vec<Expr>>,
    },
    /// Every visible row of a table at the statement's snapshot.
    SeqScan {
        /// The table.
        table: TableRef,
        /// The columns produced, by ordinal in the table.
        projection: Vec<usize>,
        /// Rows kept, over the table's columns.
        filter: Option<Expr>,
    },
    /// The rows of an index range, in the index's order.
    IndexScan {
        /// The table.
        table: TableRef,
        /// The index.
        index: IndexRef,
        /// The low end, or unbounded.
        lo: Option<KeyBound>,
        /// The high end, or unbounded.
        hi: Option<KeyBound>,
        /// Leaves out the nulls of the first column that no end has a value
        /// for.
        not_null: bool,
        /// From the last row to the first.
        backward: bool,
        /// What reads the rows relies on their order, or whole tables are not to be scanned. If not, a
        /// scan of many rows may read the table instead, in its own order.
        ordered: bool,
        /// The columns produced, by ordinal in the table.
        projection: Vec<usize>,
        /// Rows kept, over the table's columns.
        filter: Option<Expr>,
    },
    /// The rows whose first index columns equal one of several keys, each row
    /// once, in the index's order.
    IndexProbe {
        /// The table.
        table: TableRef,
        /// The index.
        index: IndexRef,
        /// What a prefix of the index's columns is to equal. The keys are
        /// all combinations; a null equals nothing.
        key: Vec<KeyPart>,
        /// From the last row to the first.
        backward: bool,
        /// What reads the rows relies on their order, or whole tables are not to be scanned. If not, a
        /// scan of many rows may read the table instead, in its own order.
        ordered: bool,
        /// The columns produced, by ordinal in the table.
        projection: Vec<usize>,
        /// Rows kept, over the table's columns.
        filter: Option<Expr>,
    },
    /// At most one row, by its whole primary key.
    PkGet {
        /// The table.
        table: TableRef,
        /// One value per primary-key column.
        key: Vec<Expr>,
        /// The columns produced, by ordinal in the table.
        projection: Vec<usize>,
        /// Kept only if true, over the table's columns.
        filter: Option<Expr>,
    },
    /// The rows of a scan of a whole table; or, once the join above knows that
    /// it wants a few keys, only those with them, found by an index.
    Keyed {
        /// The scan, a [`PhysicalPlan::SeqScan`].
        input: Box<PhysicalPlan>,
        /// The index.
        index: IndexRef,
        /// It finds one row at most by each of the join's keys.
        one: bool,
        /// Many rows that it finds are not read from the whole table instead.
        only: bool,
    },
    /// Rows where the predicate is true.
    Filter {
        /// The input.
        input: Box<PhysicalPlan>,
        /// The predicate.
        predicate: Expr,
    },
    /// Computed columns.
    Project {
        /// The input.
        input: Box<PhysicalPlan>,
        /// One expression per output column, with its name.
        exprs: Vec<(Expr, String)>,
    },
    /// Every row of the input beside each row of the sets that its values
    /// give, all sets in step, the shorter ones followed by nulls. A row
    /// whose sets are all empty is dropped, unless `outer`.
    Expand {
        /// The input.
        input: Box<PhysicalPlan>,
        /// The input's columns that are kept, by ordinal; they come first.
        carry: Vec<usize>,
        /// The calls; the columns of each follow, in order.
        sets: Vec<SetCall>,
        /// The name of a last column that numbers each input row's rows from
        /// 1, for `WITH ORDINALITY`.
        ordinality: Option<String>,
        /// `LEFT JOIN LATERAL`: a row with no other row is kept with nulls.
        outer: bool,
        /// With `outer`, the join's condition, over the output's columns.
        on: Option<Expr>,
    },
    /// The rows of each input after those of the one before (`UNION ALL`).
    Append {
        /// The inputs, whose columns have the types of `schema`.
        inputs: Vec<PhysicalPlan>,
        /// The output columns.
        schema: Schema,
    },
    /// The rows that the init value `index` gives ([`InitValue::Rows`],
    /// [`InitValue::Recursion`] or [`InitValue::Work`]), from the first.
    Common {
        /// Which init value.
        index: usize,
        /// Its columns.
        schema: Schema,
        /// The name of the `WITH` query and its alias here, for messages.
        called: Option<Box<[String; 2]>>,
    },
    /// Groups and aggregates: output is the group columns then the
    /// aggregates. No group keys is a plain aggregate: one row, even over
    /// no input. No aggregates is `DISTINCT`.
    HashAggregate {
        /// The input.
        input: Box<PhysicalPlan>,
        /// Group keys with their names.
        group_by: Vec<(Expr, String)>,
        /// Aggregates with their names.
        aggs: Vec<(AggExpr, String)>,
    },
    /// Every row of the input, which come sorted by partition and order, then its functions'
    /// results.
    Window {
        /// The input.
        input: Box<PhysicalPlan>,
        /// The columns that partitions differ in, by ordinal.
        partition: Vec<usize>,
        /// The order in a partition; each key is a column.
        order: Vec<SortKey>,
        /// The rows that a row's functions read.
        frame: Box<Frame>,
        /// The functions with their names.
        calls: Vec<(WindowFunc, String)>,
    },
    /// Rows in key order.
    Sort {
        /// The input.
        input: Box<PhysicalPlan>,
        /// Keys, most significant first.
        keys: Vec<SortKey>,
    },
    /// The first rows of a sort by the distance of a column from a value. An index gives some rows that
    /// are near, the sort is made of those, and of more and more until there are as many as the `Limit`
    /// above asks for. Where the index does not serve it is the sort of all rows.
    Nearest {
        /// The sort: a [`PhysicalPlan::Sort`] by the distance alone, the smallest first and nulls last,
        /// over one [`PhysicalPlan::SeqScan`] with nothing but filters and projections between, none of
        /// which calls a volatile function.
        input: Box<PhysicalPlan>,
        /// The same sort where its conditions allow another way to the rows than to scan them all, by
        /// other indexes. It is made of these if they are few, and where `index` does not serve.
        path: Option<Box<PhysicalPlan>>,
        /// The index.
        index: NearRef,
        /// The value, over no columns.
        query: Expr,
    },
    /// `OFFSET` then `LIMIT`.
    Limit {
        /// The input.
        input: Box<PhysicalPlan>,
        /// Rows kept, or all; an `int8` expression without columns.
        limit: Option<Expr>,
        /// Rows skipped first; an `int8` expression without columns.
        offset: Option<Expr>,
    },
    /// An equi-join: the right side is built into a hash table.
    HashJoin {
        /// The probe side.
        left: Box<PhysicalPlan>,
        /// The build side.
        right: Box<PhysicalPlan>,
        /// The kind.
        kind: JoinKind,
        /// Key pairs `(left expr, right expr)`, each over its own side; null never matches.
        keys: Vec<(Expr, Expr)>,
        /// Further condition over both sides' columns.
        residual: Option<Expr>,
    },
    /// Any join condition, by trying every pair.
    NestedLoopJoin {
        /// The outer side.
        left: Box<PhysicalPlan>,
        /// The inner side, rescanned.
        right: Box<PhysicalPlan>,
        /// The kind.
        kind: JoinKind,
        /// The condition over both sides' columns, or a cross join.
        predicate: Option<Expr>,
    },
    /// `INSERT`: the source yields the values of `columns`, in order.
    Insert {
        /// The table.
        table: TableRef,
        /// The columns written, by ordinal; the others take their defaults.
        columns: Vec<usize>,
        /// The rows.
        source: Box<PhysicalPlan>,
        /// `RETURNING`, over the table's columns as inserted.
        returning: Vec<(Expr, String)>,
        /// An `int4` over the row as inserted: which `CHECK` it is the first to break, or null.
        check: Option<Expr>,
    },
    /// `UPDATE`: the source yields whole rows of the table, as read, and then `joined`'s columns.
    Update {
        /// The table.
        table: TableRef,
        /// `(column, value)`: each value over the source's columns.
        assignments: Vec<(usize, Expr)>,
        /// The rows to change.
        source: Box<PhysicalPlan>,
        /// `RETURNING`, over the table's columns as updated and `joined`'s.
        returning: Vec<(Expr, String)>,
        /// As for an `INSERT`, over the row as updated.
        check: Option<Expr>,
        /// With `FROM`.
        joined: Option<Box<Joined>>,
    },
    /// `DELETE`: the source yields whole rows of the table, as read, and then `joined`'s columns.
    Delete {
        /// The table.
        table: TableRef,
        /// The rows to delete.
        source: Box<PhysicalPlan>,
        /// `RETURNING`, over the table's columns as deleted and `joined`'s.
        returning: Vec<(Expr, String)>,
        /// With `USING`.
        joined: Option<Box<Joined>>,
    },
}

/// One value computed once at execution start, before any row is read, in
/// order: an uncorrelated scalar subquery, or an expression over parameters
/// and constants that Postgres folds at plan time (so its error, such as
/// `22012` from `$1 / 0`, is raised even over an empty table). An expression
/// that is [stable](Expr::is_stable) is computed on its first read, because
/// Postgres computes it when a row does.
#[derive(Clone, Debug, PartialEq)]
pub enum InitValue {
    /// An expression over no columns; it may read earlier init values.
    Expr(Expr),
    /// A plan of one column: its single row's value, null for no row,
    /// `21000` for more than one.
    Subquery(Box<PhysicalPlan>),
    /// Rows that every [`PhysicalPlan::Common`] of it reads, computed once, as far as one of them
    /// has read (a `WITH` query).
    Rows(Box<PhysicalPlan>),
    /// What the step of the recursion after it reads: the rows the step before added.
    Work(Schema),
    /// The rows of a recursion, read like [`InitValue::Rows`].
    Recursion(Box<Recursion>),
}

/// `WITH RECURSIVE`: the rows of `start`, then those that `step` makes of them, then those it
/// makes of these, until it makes none.
#[derive(Clone, Debug, PartialEq)]
pub struct Recursion {
    /// The first rows.
    pub start: PhysicalPlan,
    /// The next ones.
    pub step: PhysicalPlan,
    /// `UNION`: a row equal to an earlier one is dropped.
    pub distinct: bool,
    /// The [`InitValue::Work`] that `step` reads. The init values between it and this one are
    /// of the step too: those that read it are computed anew for each.
    pub work: usize,
}

impl InitValue {
    /// Its plans.
    pub fn plans(&self) -> impl Iterator<Item = &PhysicalPlan> {
        let (one, two) = match self {
            InitValue::Expr(_) | InitValue::Work(_) => (None, None),
            InitValue::Subquery(p) | InitValue::Rows(p) => (Some(&**p), None),
            InitValue::Recursion(r) => (Some(&r.start), Some(&r.step)),
        };
        one.into_iter().chain(two)
    }

    /// Its plans, to be changed.
    pub fn plans_mut(&mut self) -> impl Iterator<Item = &mut PhysicalPlan> {
        let (one, two) = match self {
            InitValue::Expr(_) | InitValue::Work(_) => (None, None),
            InitValue::Subquery(p) | InitValue::Rows(p) => (Some(&mut **p), None),
            InitValue::Recursion(r) => (Some(&mut r.start), Some(&mut r.step)),
        };
        one.into_iter().chain(two)
    }
}

/// A statement's plan: init values, then the tree that reads them through
/// [`Expr::InitRef`].
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    /// Values computed first, in order.
    pub init: Vec<InitValue>,
    /// The plan.
    pub root: PhysicalPlan,
}

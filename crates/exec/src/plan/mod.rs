//! The physical plan: the tree `pscale-sql`'s planner lowers a statement to.
//!
//! Expressions in a node refer to its input's columns by ordinal. A scan's
//! filter refers to the table's columns, before its projection. A join's
//! output is the left input's columns then the right's (the left's alone
//! for semi and anti joins), and its key and residual expressions refer to
//! that concatenation.

mod beside;
pub mod code;
mod init;
mod joined;
mod locks;
pub mod pins;
mod refs;
mod schema;
mod table;
mod test;

pub use beside::{Beside, Test};
pub use init::{Gives, InitValue, Known, Query, Recursion, Subplan};
pub use joined::{Action, Joined, Merge, OnConflict};
pub use locks::{IfHeld, Leaf, LookAgain, RowLock, Strength};
pub use pins::Pin;
pub(crate) use pins::Pins;
pub use refs::{IndexRef, Match, Measure, NearRef, RankRef, Weighing, WordsRef};
pub use table::TableRef;
pub use test::range_tests;

use crate::expr::{AggExpr, Expr, Frame, WindowFunc};
use crate::sets::SetFunc;
use crate::types::{Field, Schema, SqlType};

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
    /// Every row of both sides; the other's columns null where nothing matched.
    Full,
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
    /// The rows of a scan of a whole table, or of those with some values in an index's first columns; or,
    /// once the join above knows that it wants a few keys, only those with them, found by an index.
    Keyed {
        /// The scan: a [`PhysicalPlan::SeqScan`], or a [`PhysicalPlan::IndexScan`] in no order.
        input: Box<PhysicalPlan>,
        /// So many first columns of the index of the latter have one value, which both ends of its
        /// range are of, and it tests nothing else. 0 for the former.
        pins: usize,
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
    /// Each input row beside each row that a subquery that reads it gives, an
    /// [`InitValue::Subplan`] of [`Gives::Rows`].
    Lateral {
        /// The left side.
        input: Box<PhysicalPlan>,
        /// Which init value the subquery is.
        index: usize,
        /// What it reads of the row, with their types.
        args: Vec<(Expr, SqlType)>,
        /// `LEFT JOIN`: a row for which it gives none stands beside nulls.
        outer: bool,
        /// The subquery's columns.
        schema: Schema,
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
        /// What the conditions ask of the columns that the index has beside: none but the rows for which all
        /// of these hold can meet them.
        beside: Vec<Beside>,
        /// With [`Measure::Bm25`], the rows of `input`'s input that the index has none of, in no order
        /// but nulls last: they come once those it has are given.
        rest: Option<Box<PhysicalPlan>>,
        /// The conditions want keys below this, a `float8` over no columns: none of `rest` unless it is
        /// above zero.
        below: Option<Expr>,
    },
    /// One row, a `bytea`: what texts are ranked by, for the words that `query` asks for. Null if that is.
    Ranking {
        /// The texts of a table, its [`PhysicalPlan::SeqScan`] of one column.
        input: Box<PhysicalPlan>,
        /// How.
        by: RankRef,
        /// The words, a `text` over no columns.
        query: Expr,
    },
    /// What one table's rows give, where only those with some words count. It is made of the rows that
    /// indexes over words find, unless another way to them is better or the indexes do not serve.
    Matching {
        /// The plan over all rows: one [`PhysicalPlan::SeqScan`], whose filter leaves none but those of
        /// `any`, and nodes with one input above it, none of which calls a volatile function.
        input: Box<PhysicalPlan>,
        /// The same by what other indexes there are, if any is of use.
        path: Option<Box<PhysicalPlan>>,
        /// `input` without the conditions that `any` stands for, if there are some that say no more than
        /// that: for rows that are found exactly.
        exact: Option<Box<PhysicalPlan>>,
        /// Whether `path` reads only the rows that an index finds and can tell how many: with few it is
        /// taken.
        bounded: bool,
        /// Those that one of these finds are all that count.
        any: Vec<Match>,
    },
    /// The rows of the input, made where those of its tables are, if they lie in several places: each place
    /// makes what comes of its own, and none depends on rows of two. In no order.
    Gather {
        /// The input, which any part of the rows may be given to.
        input: Box<PhysicalPlan>,
    },
    /// `DISTINCT ON`: of rows in the order of these columns, whatever their directions, the first
    /// of each stretch in which they are equal.
    First {
        /// The input.
        input: Box<PhysicalPlan>,
        /// The columns; nulls are equal.
        on: Vec<usize>,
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
    /// `FOR UPDATE` and the like: every row of the input whose rows of tables are locked, as it is
    /// once they are.
    LockRows {
        /// The input.
        input: Box<PhysicalPlan>,
        /// The rows to lock, in this order.
        locks: Vec<RowLock>,
        /// How a row that changed before it was locked is looked at again.
        again: Box<LookAgain>,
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
        /// `ON CONFLICT`.
        conflict: Option<Box<OnConflict>>,
    },
    /// `UPDATE` or `MERGE`: the source yields whole rows of the table, as read, and then `joined`'s columns.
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
        /// Of a `MERGE`: each row says what is done with it, and has the values of all that do.
        merge: Option<Box<Merge>>,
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

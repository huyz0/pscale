//! What a scan tells its session that passed many rows, to learn which index would have found them.

use crate::expr::Expr;
use crate::plan::{IndexRef, SortKey, TableRef};

/// A scan that has passed many rows.
#[derive(Clone, Copy, Debug)]
pub struct Passing<'a> {
    /// Its table; the divided one, if it reads a partition alone.
    pub table: &'a TableRef,
    /// The index whose entries it reads, if not the whole table; its id is 0 for the primary key's, whose
    /// entries are the rows.
    pub index: Option<&'a IndexRef>,
    /// What that has tested already of each row.
    pub held: &'a [Expr],
    /// What the scan tests of each row that it passes.
    pub filter: Option<&'a Expr>,
    /// Columns whose values a join above has found, but for few of them: only rows with those are wanted.
    pub keys: &'a [usize],
    /// The order whose first rows alone are wanted, by the table's columns.
    pub order: &'a [SortKey],
    /// So many of them.
    pub first: u64,
}

/// What an index could do for a scan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Served {
    /// The columns held equal to a value, by ordinal, sorted.
    pub equal: Vec<usize>,
    /// One more, held within a range.
    pub range: Option<usize>,
    /// The part of the scan's filter that it would stand for; none if that is all of it.
    pub test: Option<Expr>,
    /// Its rows come in the order that is wanted, so that it is read until there are enough.
    pub ordered: bool,
    /// The order goes on with the primary key's columns, so that no other may come after these.
    pub exact: bool,
}

/// What a scan did, with all its copies and over all its runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scanned {
    /// The rows that it passed.
    pub read: u64,
    /// Those that the index would have found.
    pub found: u64,
    /// How often it came to its end.
    pub ends: u32,
    /// How many keys the index would have been asked for, over all these times.
    pub keys: u64,
    /// Each row was looked up by an entry of an index.
    pub looked_up: bool,
}

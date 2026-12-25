//! What a plan names in the catalog: tables and the indexes over them.

use crate::expr::Expr;
use crate::types::Field;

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

/// An index over the words of a column, a `tsvector` or what `to_tsvector` makes of a text or a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WordsRef {
    /// The index's id in the catalog.
    pub id: u64,
    /// Its name.
    pub name: String,
    /// The indexed column, by ordinal in the table.
    pub column: usize,
    /// The number of the configuration that `to_tsvector` is given; none for a `tsvector`.
    pub config: Option<u32>,
}

/// The rows whose words, those that `index` has, each of `queries` finds: `tsquery` values, over no
/// columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    /// The index.
    pub index: WordsRef,
    /// The queries.
    pub queries: Vec<Expr>,
}

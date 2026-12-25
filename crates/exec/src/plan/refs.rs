//! What a plan names in the catalog: the indexes of its tables.

use super::Beside;
use crate::expr::Expr;

pub use pscale_text::ranking::Weighing;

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
    /// `<@>`: what a text gets by a ranking, a `bytea` that [`super::PhysicalPlan::Ranking`] gives. The index
    /// gives those rows only that have something of what is asked for.
    Bm25,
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
    /// The columns that it has beside, by ordinal.
    pub included: Vec<usize>,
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
    /// The columns that it has beside, by ordinal.
    pub included: Vec<usize>,
    /// The number of the configuration that `to_tsvector` is given; none for a `tsvector`.
    pub config: Option<u32>,
}

/// How texts are ranked.
#[derive(Clone, Debug, PartialEq)]
pub struct RankRef {
    /// The index over them.
    pub index: Option<NearRef>,
    /// The number of the configuration they are read by; none for the session's.
    pub config: Option<u32>,
    /// How they are weighed.
    pub weighing: Weighing,
}

/// The rows whose words, those that `index` has, each of `queries` finds: `tsquery` values, over no
/// columns; of these the ones for which all of `beside` hold.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    /// The index.
    pub index: WordsRef,
    /// The queries.
    pub queries: Vec<Expr>,
    /// The conditions on columns that the index has beside.
    pub beside: Vec<Beside>,
}

impl Match {
    /// The expressions it reads.
    pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
        let beside = self.beside.iter().flat_map(|b| b.exprs());
        self.queries.iter().chain(beside)
    }

    /// The same, to be changed.
    pub fn exprs_mut(&mut self) -> impl Iterator<Item = &mut Expr> {
        let beside = self.beside.iter_mut().flat_map(|b| b.exprs_mut());
        self.queries.iter_mut().chain(beside)
    }
}

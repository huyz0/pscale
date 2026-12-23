//! What a join asks a side for that finds rows by key.

use std::sync::Arc;

use crate::memory::Reservation;
use crate::types::Datum;

/// The keys that a join wants the rows of.
#[derive(Clone, Debug)]
pub struct Wanted {
    /// Each part's output column, if it is one.
    pub columns: Vec<Option<usize>>,
    /// The keys.
    pub keys: Arc<WantedKeys>,
}

/// Keys, with the memory they and what is made of them take.
#[derive(Debug)]
pub struct WantedKeys {
    /// A value for each part, none null where the part is a column.
    pub rows: Vec<Vec<Datum>>,
    /// Held for them.
    pub held: Option<Reservation>,
}

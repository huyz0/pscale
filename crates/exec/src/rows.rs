//! Batches of columns and selections of their rows.

use crate::batch::Column;
use crate::types::Datum;

/// Columns of equal length, and the live rows among them.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    /// The columns.
    pub columns: Vec<Column>,
    /// Physical rows in every column.
    pub len: usize,
    /// Live rows, ascending; `None` means all `len`.
    pub sel: Option<Vec<u32>>,
}

impl Batch {
    /// A batch with no columns and no rows, for an operator to fill.
    pub fn empty() -> Batch {
        Batch {
            columns: Vec::new(),
            len: 0,
            sel: None,
        }
    }

    /// A batch with every row live.
    pub fn new(columns: Vec<Column>, len: usize) -> Batch {
        debug_assert!(columns.iter().all(|c| c.len() == len));
        Batch {
            columns,
            len,
            sel: None,
        }
    }

    /// The number of live rows.
    pub fn rows(&self) -> usize {
        self.sel.as_ref().map_or(self.len, Vec::len)
    }

    /// The live rows' physical indexes.
    pub fn live(&self) -> Sel<'_> {
        match &self.sel {
            Some(s) => Sel::Some(s),
            None => Sel::All(self.len),
        }
    }

    /// The live rows only, as a batch without a selection.
    pub fn compact(&self) -> Batch {
        match &self.sel {
            None => self.clone(),
            Some(s) => Batch::new(self.columns.iter().map(|c| c.gather(s)).collect(), s.len()),
        }
    }

    /// Live row `i` (counting live rows) as values.
    pub fn row(&self, i: usize) -> Vec<Datum> {
        let p = self.sel.as_ref().map_or(i, |s| s[i] as usize);
        self.columns.iter().map(|c| c.datum(p)).collect()
    }

    /// The same over what `row` holds, with NULL for each column that `needs` leaves out: a value
    /// nobody reads need not be copied.
    pub fn row_into(&self, i: usize, needs: impl Fn(usize) -> bool, row: &mut Vec<Datum>) {
        let p = self.sel.as_ref().map_or(i, |s| s[i] as usize);
        row.clear();
        let value = |(at, c): (usize, &Column)| match needs(at) {
            true => c.datum(p),
            false => Datum::Null,
        };
        row.extend(self.columns.iter().enumerate().map(value));
    }
}

/// A set of physical rows: all of the first `n`, or a list.
#[derive(Clone, Copy, Debug)]
pub enum Sel<'a> {
    /// Rows `0..n`.
    All(usize),
    /// These rows, ascending.
    Some(&'a [u32]),
}

impl Sel<'_> {
    /// The number of rows.
    pub fn len(&self) -> usize {
        match self {
            Sel::All(n) => *n,
            Sel::Some(s) => s.len(),
        }
    }

    /// Whether it holds no rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Calls `f` on each row index.
    #[inline]
    pub fn for_each(&self, mut f: impl FnMut(usize)) {
        match self {
            Sel::All(n) => (0..*n).for_each(f),
            Sel::Some(s) => s.iter().for_each(|&i| f(i as usize)),
        }
    }

    /// Whether `f` holds for any row.
    #[inline]
    pub fn any(&self, mut f: impl FnMut(usize) -> bool) -> bool {
        match self {
            Sel::All(n) => (0..*n).any(f),
            Sel::Some(s) => s.iter().any(|&i| f(i as usize)),
        }
    }
}

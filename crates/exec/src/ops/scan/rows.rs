//! What an opened scan has left to read.

use crate::batch::Column;
use crate::error::Result;
use crate::ops::RowCursor;
use crate::row::Decoder;

/// The rows an opened scan has left.
pub(super) enum Rows {
    Cursor(Box<dyn RowCursor + Send>),
    /// A primary key's row, not handed out yet.
    One(Vec<u8>),
    None,
}

impl Rows {
    pub(super) fn next(&mut self, decoder: &mut Decoder, cols: &mut [Column]) -> Result<bool> {
        match self {
            // A cursor's rows are read many at a time; this one-row
            // path reads the rest of none.
            Rows::Cursor(_) | Rows::None => Ok(false),
            Rows::One(row) => {
                let r = decoder.row(row, cols);
                *self = Rows::None;
                r.map(|()| true)
            }
        }
    }
}

/// The same room, empty, for slices that live for another time.
pub(super) fn again<'b>(mut v: Vec<&[u8]>) -> Vec<&'b [u8]> {
    v.clear();
    // Collected in place, so nothing is allocated.
    v.into_iter().map(|_| &[][..]).collect()
}
